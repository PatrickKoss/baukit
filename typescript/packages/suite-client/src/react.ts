import { useAsyncData } from '@baukit/async/react';
import {
  createContext,
  createElement,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type ReactNode,
  type RefObject,
} from 'react';
import {
  SuiteAuthorizeFlow,
  type SuiteAuthorizeAuth,
  type SuiteAuthorizeSnapshot,
} from './authorize-flow.js';
import type { SuiteRequestOptions } from './api.js';
import { parseSuiteAuthorizeQuery } from './authorize.js';
import type {
  SuiteAppsNotice,
  SuiteConnectedAppsSnapshot,
  SuiteConnectedAppsStore,
  SuiteOperationResult,
} from './connected-store.js';
import { SuiteLinkedFlow, type SuiteLinkedState } from './linked-flow.js';
import type { SuiteRuntime } from './runtime.js';

export type { SuiteAuthorizeAuth, SuiteAuthorizeSnapshot } from './authorize-flow.js';
export type { SuiteLinkedState } from './linked-flow.js';

const SuiteRuntimeContext = createContext<SuiteRuntime | null>(null);

export interface SuiteRuntimeProviderProps {
  /** Build it in `useMemo` on the signed-in account. A replaced runtime is deactivated. */
  readonly runtime: SuiteRuntime;
  readonly children?: ReactNode;
}

export function SuiteRuntimeProvider({ runtime, children }: SuiteRuntimeProviderProps): ReactNode {
  useLayoutEffect(() => {
    runtime.activate();
    return runtime.deactivate;
  }, [runtime]);
  return createElement(SuiteRuntimeContext.Provider, { value: runtime }, children);
}

export function useSuiteRuntime(): SuiteRuntime {
  const runtime = useContext(SuiteRuntimeContext);
  if (runtime === null) throw new Error('SuiteRuntimeProvider is missing.');
  return runtime;
}

function useLatest<T>(value: T): RefObject<T> {
  const latest = useRef(value);
  useLayoutEffect(() => {
    latest.current = value;
  }, [value]);
  return latest;
}

/** The options for the requests that a press on "Try again" starts. The press counts once. */
function takePress(pressed: RefObject<boolean>): SuiteRequestOptions | undefined {
  if (!pressed.current) return undefined;
  pressed.current = false;
  return { passNetworkHold: true };
}

export interface ConnectedAppsModel
  extends SuiteConnectedAppsSnapshot, Pick<SuiteConnectedAppsStore, 'load' | 'run' | 'clearError'> {
  /** Leaving the screen drops a connect whose sign-in has not opened. */
  readonly connect: (peerApp: string) => Promise<SuiteOperationResult>;
}

/** Drops the connect that this screen prepares when the screen unmounts or loses the focus. */
function useConnectWhileShown(
  store: SuiteConnectedAppsStore,
  focused: boolean,
): ConnectedAppsModel['connect'] {
  const visit = useRef<AbortController>(null);
  useLayoutEffect(() => {
    if (!focused) return;
    const current = new AbortController();
    visit.current = current;
    return () => {
      current.abort();
    };
  }, [focused, store]);
  return useCallback(
    (peerApp) => store.connect(peerApp, { signal: visit.current?.signal }),
    [store],
  );
}

/**
 * Loads the connected apps on mount. The actions never reject: read `error` and `notice`, which are
 * cleared when the screen unmounts.
 */
export function useConnectedApps(
  options: {
    /** The token from the URL that `useSuiteLinked` handed over. */
    readonly noticeToken?: string | undefined;
    /** Runs once per success, for a screen reader announcement. */
    readonly onAnnounce?: ((notice: SuiteAppsNotice) => void) | undefined;
    /**
     * Whether the screen has the focus. Pass it when the navigation library keeps the screen mounted
     * behind another one, as `useIsFocused` of Expo Router reports it. Defaults to `true`.
     */
    readonly focused?: boolean | undefined;
  } = {},
): ConnectedAppsModel {
  const { noticeToken, onAnnounce, focused = true } = options;
  const { store } = useSuiteRuntime();
  const snapshot = useSyncExternalStore(store.subscribe, store.getSnapshot, store.getSnapshot);
  useAsyncData(useCallback(() => store.load(), [store]));
  useEffect(() => {
    if (noticeToken !== undefined) store.receiveNotice(noticeToken);
  }, [store, noticeToken]);
  useEffect(() => {
    if (onAnnounce === undefined) return;
    const announcement = store.takeAnnouncement();
    if (announcement !== null) onAnnounce(announcement);
  }, [store, snapshot.notice, onAnnounce]);
  useEffect(() => store.showResult(), [store]);
  const connect = useConnectWhileShown(store, focused);
  const { load, run, clearError } = store;
  return { ...snapshot, load, connect, run, clearError };
}

/**
 * Reloads the connected apps when `subscribe` reports that the user came back, for example from
 * `AppState` or `visibilitychange`. Wrap `subscribe` in `useCallback`.
 */
export function useSuiteRefreshOnResume(subscribe: (onResume: () => void) => () => void): void {
  const { store } = useSuiteRuntime();
  useEffect(() => subscribe(() => void store.load()), [store, subscribe]);
}

export interface SuiteSignInState {
  /** The product is still restoring its session. Nothing starts before that ends. */
  readonly restoring: boolean;
  readonly signedIn: boolean;
}

export interface SuiteAuthorizeModel extends SuiteAuthorizeSnapshot {
  /**
   * Counts as a press: the request goes out although network failures hold the origin. In the
   * `redirect` state this follows the same URL again, for a user who came back.
   */
  readonly approve: () => Promise<void>;
  /** Counts as a press, as `approve` does. Does nothing in the `redirect` state. */
  readonly deny: () => Promise<void>;
  readonly switchAccount: () => Promise<void>;
  /**
   * Starts the request over, with a new sign-in when there is no session. Its requests go out although
   * network failures hold the origin, so call it for a press only.
   */
  readonly retry: () => void;
}

function pageIsFramed(runtime: SuiteRuntime): boolean {
  return runtime.platform === 'web' && globalThis.top !== globalThis.self;
}

/** Runs the consent page for the query of its URL. The actions never reject: read `state`. */
export function useSuiteAuthorize(
  options: SuiteSignInState & {
    readonly query: string;
    readonly auth: SuiteAuthorizeAuth;
  },
): SuiteAuthorizeModel {
  const { query, restoring, signedIn } = options;
  const runtime = useSuiteRuntime();
  const auth = useLatest(options.auth);
  const [attempt, setAttempt] = useState(0);
  const pressed = useRef(false);
  const [switching, setSwitching] = useState<{
    readonly flow: SuiteAuthorizeFlow;
    readonly runtime: SuiteRuntime;
    readonly query: string;
  }>();

  const next = useMemo(
    () => ({
      attempt,
      query,
      flow: new SuiteAuthorizeFlow({
        runtime,
        input: parseSuiteAuthorizeQuery(new URLSearchParams(query)),
        framed: pageIsFramed(runtime),
        signedIn,
        auth: {
          signIn: (returnPath) => auth.current.signIn(returnPath),
          signOut: (returnPath) => auth.current.signOut(returnPath),
          displayName: () => auth.current.displayName(),
        },
      }),
    }),
    [runtime, query, signedIn, auth, attempt],
  );
  const isSwitching = switching?.query === query && !(signedIn && switching.runtime !== runtime);
  if (switching !== undefined && !isSwitching) setSwitching(undefined);
  const [shown, setShown] = useState(next);
  const sessionEnded = !signedIn && shown.query === query && shown.attempt === attempt;
  const current = sessionEnded && shown.flow.outlivesSession() ? shown : next;
  if (shown !== current) setShown(current);
  const flow = isSwitching ? switching.flow : current.flow;

  useEffect(() => {
    if (!restoring) flow.start(signedIn ? takePress(pressed) : undefined);
  }, [flow, restoring, signedIn]);
  useEffect(
    () => () => {
      flow.stop();
    },
    [flow],
  );
  const snapshot = useSyncExternalStore(flow.subscribe, flow.getSnapshot, flow.getSnapshot);

  return {
    ...snapshot,
    approve: flow.approve,
    deny: flow.deny,
    switchAccount: () => {
      setSwitching({ flow, runtime, query });
      return flow.switchAccount();
    },
    retry: () => {
      flow.allowLogin();
      setSwitching(undefined);
      pressed.current = true;
      setAttempt((previous) => previous + 1);
    },
  };
}

export interface SuiteLinkedModel {
  readonly state: SuiteLinkedState;
  /**
   * Starts the sign-in again after it failed. The connection it completes then goes out although
   * network failures hold the origin, so call it for a press only.
   */
  readonly retry: () => void;
}

const connectionOf = (url: string): string | null => new URL(url).searchParams.get('state');

/**
 * Completes the link of the callback URL and removes it from the history. A router can keep the page
 * open for the callback of the next connection, which then replaces the last one.
 */
export function useSuiteLinked(
  options: SuiteSignInState & {
    /** `location.href` on web, `suiteLinkedUrl` with the route parameters on native. */
    readonly url: string;
    readonly auth: Pick<SuiteAuthorizeAuth, 'signIn'>;
    /** Opens the connected apps. Pass the token on to `useConnectedApps`. */
    readonly onConnectedApps: (noticeToken: string | undefined) => void;
  },
): SuiteLinkedModel {
  const { restoring, signedIn } = options;
  const runtime = useSuiteRuntime();
  const [url, setUrl] = useState(options.url);
  const connection = connectionOf(options.url);
  if (connection !== null && connection !== connectionOf(url)) setUrl(options.url);
  const latest = useLatest(options);
  const [attempt, setAttempt] = useState(0);
  const pressed = useRef(false);
  const { flow } = useMemo(
    () => ({
      attempt,
      flow: new SuiteLinkedFlow({
        runtime,
        url,
        signedIn,
        auth: { signIn: (returnPath) => latest.current.auth.signIn(returnPath) },
        onConnectedApps: (noticeToken) => {
          latest.current.onConnectedApps(noticeToken);
        },
      }),
    }),
    [runtime, url, signedIn, latest, attempt],
  );
  useEffect(
    () => flow.start(restoring, !restoring && signedIn ? takePress(pressed) : undefined),
    [flow, restoring, signedIn],
  );
  const { state } = useSyncExternalStore(flow.subscribe, flow.getSnapshot, flow.getSnapshot);
  return {
    state,
    retry: () => {
      flow.allowLogin();
      pressed.current = true;
      setAttempt((previous) => previous + 1);
    },
  };
}
