import type { SuiteClient, SuiteRequestOptions } from './api.js';
import type { SuiteLink, SuitePeer } from './api.js';
import { suiteFailure, type SuiteFailure } from './failure.js';
import type { SuiteConnectOptions, SuiteSession } from './session.js';
export type ConnectedAppsState =
  | { readonly type: 'loading' }
  | {
      readonly type: 'ready';
      readonly peers: readonly SuitePeer[];
      readonly links: readonly SuiteLink[];
      readonly completed?: { readonly peerApp: string; readonly requestId: string };
    }
  | { readonly type: 'connecting'; readonly peerApp: string }
  | { readonly type: 'denied' | 'cancelled' }
  | ({
      readonly type: 'failed';
      readonly completed?: { readonly peerApp: string; readonly requestId: string };
    } & SuiteFailure);
export function suiteConnectionState(
  link: SuiteLink | undefined,
): 'not_connected' | 'connected' | 'needs_attention' | 'disabled' {
  if (link === undefined || link.status === 'revoked') return 'not_connected';
  if (link.status === 'needs_attention') return 'needs_attention';
  if (link.deliveryHealth === 'needs_attention' || link.deliveryHealth === 'disabled')
    return link.deliveryHealth;
  return 'connected';
}
export class ConnectedApps {
  #state: ConnectedAppsState = { type: 'loading' };
  public constructor(
    private readonly client: SuiteClient,
    private readonly session: SuiteSession,
  ) {}
  public get state(): ConnectedAppsState {
    return this.#state;
  }
  /** Pass `passNetworkHold: true` when a person pressed a button for it. */
  public async load(options?: SuiteRequestOptions): Promise<ConnectedAppsState> {
    this.#state = { type: 'loading' };
    try {
      const [peers, links] = await Promise.all([
        this.client.peers(options),
        this.client.list(options),
      ]);
      this.#state = { type: 'ready', peers, links };
    } catch (error) {
      this.#state = { type: 'failed', ...suiteFailure(error) };
    }
    return this.#state;
  }
  /**
   * Connecting an already linked peer uses the same flow and replaces both links. A dropped connect
   * puts the state back. It counts as a press, as `SuiteSession.connect` does. The load after it does
   * not.
   */
  public async connect(
    peerApp: string,
    options: SuiteConnectOptions = {},
  ): Promise<ConnectedAppsState> {
    if (this.#state.type === 'connecting') return this.#state;
    const before = this.#state;
    this.#state = { type: 'connecting', peerApp };
    try {
      const result = await this.session.connect(peerApp, options);
      if (result.type === 'connected') {
        const loaded = await this.load();
        if (loaded.type === 'ready' || loaded.type === 'failed') {
          this.#state = {
            ...loaded,
            completed: { peerApp, requestId: result.requestId },
          };
        }
        return this.#state;
      }
      this.#state =
        result.type === 'cancelled' && result.dropped === true ? before : { type: result.type };
    } catch (error) {
      this.#state = { type: 'failed', ...suiteFailure(error) };
    }
    return this.#state;
  }
}
