import type { SuiteClient, SuiteLink, SuitePeer, SuiteRequestOptions } from './api.js';
import { suiteFailure, type SuiteFailure } from './failure.js';
import type { SuiteNavigationStore } from './navigation.js';
import type { SuiteConnectOptions, SuiteSession } from './session.js';
import { Snapshot } from './snapshot.js';

export type SuiteLinkAction = 'updated' | 'tested' | 'reenabled' | 'replayed' | 'disconnected';

/** What the last operation ended with. Products map `kind` to their own text. */
export interface SuiteAppsNotice {
  readonly kind: 'connected' | 'denied' | 'cancelled' | SuiteLinkAction;
  /** `null` for a connection that a redirect completed. */
  readonly peerApp: string | null;
}

export interface SuiteAppsError extends SuiteFailure {
  /** A good load clears a `load` error. An `action` error stays until the next action. */
  readonly source: 'load' | 'action';
}

export interface SuiteConnectedAppsSnapshot {
  /** The last good list, also after a failed load or action. `null` before the first one. */
  readonly peers: readonly SuitePeer[] | null;
  readonly links: readonly SuiteLink[];
  /** The server has no other apps configured. */
  readonly standalone: boolean;
  readonly loading: boolean;
  /** The app of the running operation. It stays until the list behind it is fresh. */
  readonly busyPeer: string | null;
  /** What runs on `busyPeer`. */
  readonly busyAction: 'connect' | SuiteLinkAction | null;
  readonly error: SuiteAppsError | null;
  readonly notice: SuiteAppsNotice | null;
}

/**
 * How an operation ended. `done` also covers a connect that the user cancelled or denied: read
 * `notice`. `skipped` means that another operation was running, that the account changed or that the
 * `signal` dropped the connect. There is nothing to show then.
 */
export type SuiteOperationResult = 'done' | 'failed' | 'skipped';

interface OperationEnd {
  readonly kind: SuiteAppsNotice['kind'];
  readonly announce: boolean;
}

interface SuiteLists {
  readonly peers: readonly SuitePeer[];
  readonly links: readonly SuiteLink[];
}

interface StoreState extends Omit<SuiteConnectedAppsSnapshot, 'error'> {
  readonly loadFailure: SuiteFailure | null;
  readonly actionFailure: SuiteFailure | null;
}

const INITIAL: StoreState = {
  peers: null,
  links: [],
  standalone: false,
  loading: false,
  busyPeer: null,
  busyAction: null,
  notice: null,
  loadFailure: null,
  actionFailure: null,
};

function snapshotOf({
  loadFailure,
  actionFailure,
  ...state
}: StoreState): SuiteConnectedAppsSnapshot {
  if (actionFailure !== null)
    return { ...state, error: { ...actionFailure, source: 'action' as const } };
  if (loadFailure !== null) return { ...state, error: { ...loadFailure, source: 'load' as const } };
  return { ...state, error: null };
}

async function fetchLists(client: SuiteClient, options?: SuiteRequestOptions): Promise<SuiteLists> {
  const [peers, links] = await Promise.allSettled([client.peers(options), client.list(options)]);
  if (peers.status === 'rejected') throw peers.reason;
  if (links.status === 'fulfilled') return { peers: peers.value, links: links.value };
  if (peers.value.length === 0) return { peers: [], links: [] };
  throw links.reason;
}

/**
 * The connected apps of one account. Operations never reject: their failure is in the snapshot.
 * Only the newest load publishes its list, and an operation makes every earlier load old.
 */
export class SuiteConnectedAppsStore {
  #state = INITIAL;
  readonly #snapshot = new Snapshot(snapshotOf(INITIAL));
  #active = true;
  #newestLoad = 0;
  #activation = 0;
  #screens = 0;
  #announcement: SuiteAppsNotice | null = null;

  public constructor(
    private readonly client: SuiteClient,
    private readonly session: SuiteSession,
    private readonly navigation: SuiteNavigationStore,
  ) {}

  public readonly getSnapshot = this.#snapshot.get;
  public readonly subscribe = this.#snapshot.subscribe;

  public activate(): void {
    this.#active = true;
  }

  /** Drops the results of everything in flight. */
  public deactivate(): void {
    this.#active = false;
    this.#activation += 1;
    this.#newestLoad += 1;
    this.#publish({ loading: false, busyPeer: null, busyAction: null });
  }

  /** Pass `passNetworkHold: true` when a person pressed a button for it. */
  public readonly load = async (options?: SuiteRequestOptions): Promise<void> => {
    if (!this.#active) return;
    this.#newestLoad += 1;
    const load = this.#newestLoad;
    this.#publish({ loading: true });
    try {
      const { peers, links } = await fetchLists(this.client, options);
      if (load !== this.#newestLoad) return;
      this.#publish({
        peers,
        links,
        standalone: peers.length === 0,
        loading: false,
        loadFailure: null,
      });
    } catch (error) {
      if (load !== this.#newestLoad) return;
      this.#publish({ loading: false, loadFailure: suiteFailure(error) });
    }
  };

  /**
   * Connects or reconnects an app. Does nothing while another operation runs. It counts as a press: its
   * requests go out although network failures hold the origin, so never call it on a timer or an app
   * resume. The load after it does not count as one.
   */
  public readonly connect = (
    peerApp: string,
    options: SuiteConnectOptions = {},
  ): Promise<SuiteOperationResult> =>
    this.#perform(peerApp, 'connect', async () => {
      const result = await this.session.connect(peerApp, options);
      if (result.type === 'cancelled' && result.dropped === true) return null;
      if (result.type !== 'connected') return { kind: result.type, announce: false };
      const announce = this.navigation.claimSuiteConnectionAnnouncement(result.requestId);
      return { kind: 'connected', announce };
    });

  /**
   * Runs one change of a link. Does nothing while another operation runs. It counts as a press: every
   * request of the client that `operation` gets goes out although network failures hold the origin. A
   * request of another client stays held. The load after it does not count as a press.
   */
  public readonly run = (
    peerApp: string,
    action: SuiteLinkAction,
    operation: (client: SuiteClient) => Promise<unknown>,
  ): Promise<SuiteOperationResult> =>
    this.#perform(peerApp, action, async () => {
      await operation(this.client.forPress());
      return { kind: action, announce: true };
    });

  /** Takes the one-time token that the linked page put into the settings URL. */
  public readonly receiveNotice = (token: string): void => {
    const received = this.navigation.consumeSuiteNotice(token);
    if (received === null) return;
    const { connected, errorCode, details } = received.notice;
    const notice: SuiteAppsNotice | null = connected ? { kind: 'connected', peerApp: null } : null;
    if (received.announce) this.#announcement = notice;
    this.#publish({
      notice,
      actionFailure:
        errorCode === null
          ? null
          : { code: errorCode, ...(details === undefined ? {} : { details }) },
    });
  };

  /** Returns a success that assistive technology has to hear, once. */
  public readonly takeAnnouncement = (): SuiteAppsNotice | null => {
    const announcement = this.#announcement;
    this.#announcement = null;
    return announcement;
  };

  public readonly clearError = (): void => {
    this.#publish({ loadFailure: null, actionFailure: null });
  };

  /**
   * Call it when a screen shows the result of the last operation, and the returned function when the
   * screen goes away. The result is cleared once no screen shows it, so it does not come back. A
   * screen that leaves and returns at once, as in React's strict mode, keeps it.
   */
  public readonly showResult = (): (() => void) => {
    this.#screens += 1;
    return () => {
      this.#screens -= 1;
      void Promise.resolve().then(() => {
        if (this.#screens === 0) this.#publish({ notice: null, actionFailure: null });
      });
    };
  };

  async #perform(
    peerApp: string,
    busyAction: 'connect' | SuiteLinkAction,
    work: () => Promise<OperationEnd | null>,
  ): Promise<SuiteOperationResult> {
    if (!this.#active || this.#state.busyPeer !== null) return 'skipped';
    const activation = this.#activation;
    this.#newestLoad += 1;
    this.#publish({ busyPeer: peerApp, busyAction, notice: null, actionFailure: null });
    let result: SuiteOperationResult = 'done';
    try {
      const end = await work();
      if (activation !== this.#activation) return 'skipped';
      if (end === null) return await this.#endWithoutResult();
      const { kind, announce } = end;
      const notice = { kind, peerApp };
      if (announce) this.#announcement = notice;
      this.#publish({ notice });
    } catch (error) {
      if (activation !== this.#activation) return 'skipped';
      this.#publish({ actionFailure: suiteFailure(error) });
      result = 'failed';
    }
    await this.load();
    if (activation === this.#activation) this.#publish({ busyPeer: null, busyAction: null });
    return result;
  }

  async #endWithoutResult(): Promise<SuiteOperationResult> {
    this.#publish({ busyPeer: null, busyAction: null });
    if (this.#state.loading) await this.load();
    return 'skipped';
  }

  #publish(change: Partial<StoreState>): void {
    this.#state = { ...this.#state, ...change };
    this.#snapshot.update(snapshotOf(this.#state));
  }
}
