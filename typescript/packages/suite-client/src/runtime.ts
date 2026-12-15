import { hasErrorCode } from '@baukit/type-guards';
import type {
  NativeAuthSessionRunner,
  OAuthSessionResult,
  OAuthSessionStorage,
} from '@baukit/integrations-client';
import { SuiteClient, SuiteFlowError, type SuiteTransport } from './api.js';
import { ConnectedApps } from './connected.js';
import { SuiteConnectedAppsStore } from './connected-store.js';
import { createDefaultLoginClaims, type SuiteLoginClaims } from './login-claims.js';
import { createSuiteNavigationStore, type SuiteNavigationStore } from './navigation.js';
import { SuiteSession } from './session.js';
import type { SuiteAuthorizeUrlPolicy, SuiteReturnPolicy } from './urls.js';

export interface SuiteRuntimeOptions extends SuiteReturnPolicy {
  readonly transport: SuiteTransport;
  /** Whether the account this runtime was built for is still signed in. */
  readonly isCurrentIdentity: () => boolean | Promise<boolean>;
  /** Build it with `createSuiteOAuthStorage`. */
  readonly storage: OAuthSessionStorage;
  readonly randomUUID: () => string;
  readonly authorizeUrlPolicy?: SuiteAuthorizeUrlPolicy;
  /** Required on native. Throw for a result that is neither a success nor a cancellation. */
  readonly native?: NativeAuthSessionRunner;
  /** Leaves the page for `url`. Defaults to `location.assign`. */
  readonly navigate?: (url: string) => void;
  /** Defaults to `sessionStorage` on web and to memory on native. */
  readonly loginClaims?: SuiteLoginClaims;
}

/** Everything the suite screens of one signed-in account share. */
export interface SuiteRuntime extends SuiteReturnPolicy {
  readonly client: SuiteClient;
  readonly session: SuiteSession;
  readonly connected: ConnectedApps;
  readonly navigation: SuiteNavigationStore;
  readonly store: SuiteConnectedAppsStore;
  readonly loginClaims: SuiteLoginClaims;
  readonly navigate: (url: string) => void;
  readonly activate: () => void;
  /**
   * Call it when the account changes. Requests in flight then fail with `unauthenticated`, or with
   * `profile_erased` when the server answered that.
   */
  readonly deactivate: () => void;
}

function identityBoundTransport(
  transport: SuiteTransport,
  isCurrent: () => Promise<boolean>,
): SuiteTransport {
  const assertCurrent = async (): Promise<void> => {
    if (!(await isCurrent())) throw new SuiteFlowError('unauthenticated');
  };
  return {
    async request(method, path, body): Promise<unknown> {
      await assertCurrent();
      try {
        const answer = await transport.request(method, path, body);
        await assertCurrent();
        return answer;
      } catch (error) {
        if (!hasErrorCode(error, 'profile_erased')) await assertCurrent();
        throw error;
      }
    },
  };
}

function scheduleTimeout(callback: () => void, timeoutMs: number): () => void {
  const handle = setTimeout(callback, timeoutMs);
  return () => {
    clearTimeout(handle);
  };
}

/** Ends a redirect when Back restores this page, with its memory, from the back/forward cache. */
function pageRestored(): Promise<OAuthSessionResult> {
  return new Promise((resolve) => {
    const onPageShow = (event: PageTransitionEvent): void => {
      if (!event.persisted) return;
      globalThis.removeEventListener('pageshow', onPageShow);
      resolve({ type: 'cancelled' });
    };
    globalThis.addEventListener('pageshow', onPageShow);
  });
}

/** Builds one runtime per account. A runtime is active until `deactivate` is called. */
export function createSuiteRuntime(options: SuiteRuntimeOptions): SuiteRuntime {
  const { platform, origin, native, authorizeUrlPolicy } = options;
  const navigate =
    options.navigate ??
    ((url: string) => {
      globalThis.location.assign(url);
    });
  let active = true;
  const client = new SuiteClient(
    identityBoundTransport(
      options.transport,
      async () => (await options.isCurrentIdentity()) && active,
    ),
  );
  const session = new SuiteSession({
    client,
    platform,
    origin,
    ...(authorizeUrlPolicy === undefined ? {} : { authorizeUrlPolicy }),
    coordinator: {
      storage: options.storage,
      createStateNonce: options.randomUUID,
      clock: { now: () => Date.now(), schedule: scheduleTimeout },
      redirect: {
        authorize: ({ authorizationUrl }) => {
          const returned = pageRestored();
          navigate(authorizationUrl);
          return returned;
        },
      },
      ...(native === undefined ? {} : { native }),
    },
  });
  const navigation = createSuiteNavigationStore(options.randomUUID);
  const store = new SuiteConnectedAppsStore(client, session, navigation);
  return {
    platform,
    origin,
    client,
    session,
    connected: new ConnectedApps(client, session),
    navigation,
    store,
    loginClaims: options.loginClaims ?? createDefaultLoginClaims(platform),
    navigate,
    activate: () => {
      active = true;
      store.activate();
    },
    deactivate: () => {
      active = false;
      store.deactivate();
    },
  };
}
