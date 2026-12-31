import {
  createElement,
  Fragment,
  useCallback,
  useEffect,
  useState,
  type PropsWithChildren,
  type ReactElement,
} from 'react';
import { ClerkProvider, getClerkInstance, useAuth, useClerk } from '@clerk/expo';
import { useHostedAuth } from '@clerk/expo/hosted-auth';
import { fullJitterBackoffMs } from '@baukit/api-runtime/backoff';
import {
  createStuckWorkWatch,
  ignoreFailure,
  withTimeLimit,
  type StuckWorkWatch,
} from '@baukit/async';
import { isRecord } from '@baukit/type-guards';
import type { SecureStoragePort } from './index.js';
import { ClerkNativeClient, type ClerkNativePort } from './clerk.js';
import { isClerkSignedOutError } from '@baukit/api-runtime/clerk-refusal';

/** A load that takes longer than this gets a second attempt beside it. */
const LOAD_PATIENCE_MS = 10_000;
/**
 * The SDK repeats a failed request for about 35 seconds, and a request without an answer would otherwise
 * keep the next load from starting.
 */
const LOAD_STEP_MS = 45_000;
const TOKEN_STUCK_MS = 45_000;
/** Half of the wait is fixed and half is random, so the waits grow from 1 s to 30 s. */
const HALF_WAIT = { baseDelayMs: 1_000, maxDelayMs: 15_000 };
/** The SDK takes over a finished load only on a new mount, and only after it cleaned up the old one. */
const REMOUNT_DELAY_MS = 50;

function hasId(value: unknown): boolean {
  return isRecord(value) && typeof value['id'] === 'string' && value['id'] !== '';
}

/** Whether Clerk answered that the device has no client. The SDK keeps an empty client for that. */
const answersWithoutClient = new WeakMap<object, boolean>();

/** Listens to the answers of Clerk through the hook that `@clerk/expo` uses for its device token. */
function watchClientAnswers(sdk: object): void {
  if (answersWithoutClient.has(sdk) || !isRecord(sdk)) return;
  const onAfterResponse = sdk['__internal_onAfterResponse'];
  if (typeof onAfterResponse !== 'function') return;
  answersWithoutClient.set(sdk, false);
  onAfterResponse.call(sdk, (request: unknown, response: unknown) => {
    if (!isRecord(request) || request['path'] !== '/client' || !isRecord(response)) return;
    const payload = response['payload'];
    const isAnswer = response['ok'] === true && isRecord(payload);
    answersWithoutClient.set(sdk, isAnswer && payload['response'] === null);
  });
}

/**
 * The SDK also counts as loaded with an empty client of its own, for example when the system says that
 * the device is offline. Only a client that Clerk sent has an ID.
 */
function isAnsweredByClerk(sdk: unknown): boolean {
  if (!isRecord(sdk)) return false;
  if (hasId(sdk['client'])) return true;
  const environment = sdk['environment'];
  return (
    answersWithoutClient.get(sdk) === true &&
    isRecord(environment) &&
    hasId(environment['displayConfig'])
  );
}

type ClerkSdk = ReturnType<typeof getClerkInstance>;

/** The SDKs that `reload` loaded and whose person the client has not taken over yet. */
const reloaded = new WeakSet();

/**
 * The SDK chooses a session only for the first client it gets. After a start with an empty client it
 * lists the session of the person and has no user, which would look like a sign-out. Returns the
 * session that the SDK would have chosen.
 */
function sessionToActivate({ client, session }: ClerkSdk) {
  if (session || client === undefined) return undefined;
  const { lastActiveSessionId, signedInSessions } = client;
  const lastActive = signedInSessions.find(({ id }) => id === lastActiveSessionId);
  return lastActive ?? signedInSessions[0];
}

/** After a failure the session stays inactive, and the next load activates it. */
async function activateListedSession(sdk: ClerkSdk, client: ClerkNativeClient): Promise<void> {
  const session = reloaded.has(sdk) ? sessionToActivate(sdk) : undefined;
  if (session === undefined) return;
  try {
    await withTimeLimit(sdk.setActive({ session: session.id }), LOAD_STEP_MS, () => {
      session.clearCache();
    });
  } catch (cause) {
    client.reportFailure(cause);
  }
}

function listsSessions({ client }: { readonly client?: unknown }): boolean {
  return client === undefined || (isRecord(client) && Array.isArray(client['signedInSessions']));
}

function hasAnswer(sdk: ClerkSdk): boolean {
  if (!isAnsweredByClerk(sdk)) return false;
  return !reloaded.has(sdk) || (listsSessions(sdk) && sessionToActivate(sdk) === undefined);
}

function retryDelayMs(failures: number): number {
  const fixed = fullJitterBackoffMs(failures, { ...HALF_WAIT, random: () => 1 });
  return fixed + fullJitterBackoffMs(failures, HALF_WAIT);
}

type Clerk = ReturnType<typeof useClerk>;

/** The SDK drops its session before it asks Clerk to end it. Set while a sign-out has not succeeded. */
interface HeldSession {
  session?: Clerk['session'];
}

function activeSession(clerk: Clerk, held: HeldSession): Clerk['session'] {
  const session = clerk.session ?? held.session;
  return session?.status === 'pending' ? undefined : session;
}

function isPendingSession(clerk: Clerk, held: HeldSession): boolean {
  return (clerk.session ?? held.session)?.status === 'pending';
}

/**
 * The SDK shares a running token request with every later call and drops the late answer of one that left
 * its cache. So a request leaves the cache only when it gets no answer at all.
 */
function clerkPort(
  clerk: Clerk,
  startHostedAuth: ReturnType<typeof useHostedAuth>['startHostedAuth'],
  held: HeldSession,
  watchToken: StuckWorkWatch,
): ClerkNativePort {
  return {
    subject: () => activeSession(clerk, held)?.user.id,
    isPending: () => isPendingSession(clerk, held),
    getToken: async (skipCache) => {
      const session = activeSession(clerk, held);
      if (!session) return null;
      const token = session.getToken({ skipCache });
      watchToken(token, () => {
        session.clearCache();
      });
      return token;
    },
    signIn: async () => {
      const signedIn = (await startHostedAuth()).createdSessionId !== null;
      if (signedIn) held.session = undefined;
      return signedIn;
    },
    signOut: async () => {
      const leaving = clerk.session ?? held.session;
      held.session = leaving;
      await clerk.signOut();
      const unreachable = clerk.client.signedInSessions.length > 0;
      if (unreachable) throw new Error('Clerk did not end the session.');
      if (held.session === leaving) held.session = undefined;
    },
  };
}

/** The secure storage as the SDK uses it, and a way to drop everything the SDK keeps there. */
function createTokenCache(storage: SecureStoragePort) {
  const keys = new Set<string>();
  return {
    getToken: (key: string) => {
      keys.add(key);
      return storage.get(key);
    },
    saveToken: (key: string, value: string) => {
      keys.add(key);
      return storage.set(key, value);
    },
    clearToken: (key: string) => storage.delete(key),
    clear: () => Promise.all([...keys].map((key) => storage.delete(key))),
  };
}

/** Loads the SDK again. Resolves to whether Clerk answered. */
async function reload(
  client: ClerkNativeClient,
  tokenCache: ReturnType<typeof createTokenCache>,
): Promise<boolean> {
  let failure: unknown;
  try {
    const sdk = getClerkInstance();
    reloaded.add(sdk);
    if (answersWithoutClient.has(sdk)) answersWithoutClient.set(sdk, false);
    const answer = sdk.loaded
      ? sdk.__internal_reloadInitialResources()
      : sdk.load({ standardBrowser: false });
    await withTimeLimit(answer, LOAD_STEP_MS);
    if (isAnsweredByClerk(sdk)) await activateListedSession(sdk, client);
    if (hasAnswer(sdk)) return true;
  } catch (cause) {
    failure = cause;
  }
  if (isClerkSignedOutError(failure)) {
    await ignoreFailure(
      tokenCache.clear(),
      'Clerk refuses the kept device token again, and the next load retries',
    );
  }
  await ignoreFailure(
    client.loadFailed(failure),
    'the client closed the session, and Clerk refuses it at every later load',
  );
  return false;
}

/** Repeats `load` with growing waits until it answers `true`, then calls `onLoaded`. */
function retryLoad(
  load: () => Promise<boolean>,
  onLoaded: () => void,
  firstDelayMs: number,
): () => void {
  let isActive = true;
  let timer: ReturnType<typeof setTimeout>;
  const schedule = (failures: number, delayMs: number): void => {
    timer = setTimeout(() => {
      void load().then((isLoaded) => {
        if (!isActive) return;
        if (isLoaded) onLoaded();
        else schedule(failures + 1, retryDelayMs(failures));
      });
    }, delayMs);
  };
  schedule(0, firstDelayMs);
  return () => {
    isActive = false;
    clearTimeout(timer);
  };
}

/** The SDK can fail before React subscribes to it, so this also asks for the status it had. */
function useClerkStatus(clerk: Clerk): Clerk['status'] {
  const [status, setStatus] = useState(clerk.status);
  useEffect(() => {
    clerk.on('status', setStatus, { notify: true });
    return () => {
      clerk.off('status', setStatus);
    };
  }, [clerk]);
  return status;
}

/** Mounts its content again on request. */
function Remountable({
  render,
}: {
  readonly render: (remount: () => void) => ReactElement;
}): ReactElement | null {
  const [isMounted, setMounted] = useState(true);
  const remount = useCallback(() => {
    setMounted(false);
  }, []);
  useEffect(() => {
    if (isMounted) return undefined;
    const timer = setTimeout(() => {
      setMounted(true);
    }, REMOUNT_DELAY_MS);
    return () => {
      clearTimeout(timer);
    };
  }, [isMounted]);
  return isMounted ? render(remount) : null;
}

/**
 * Creates a Clerk SDK provider and its product-facing client together. The app renders beside the SDK
 * and not below it, because the SDK is mounted again after a start without network.
 */
export function createClerkExpoClient(
  publishableKey: string,
  storage: SecureStoragePort,
): { client: ClerkNativeClient; Provider: (props: PropsWithChildren) => ReactElement } {
  const client = new ClerkNativeClient({
    storage,
    storageKey: `clerk.${publishableKey.replace(/[^\w.-]/gu, '_')}.session`,
  });
  const tokenCache = createTokenCache(storage);
  const held: HeldSession = {};
  const watchToken = createStuckWorkWatch(TOKEN_STUCK_MS);

  function Bridge({ remount }: { readonly remount: () => void }) {
    useState(() => {
      watchClientAnswers(getClerkInstance());
    });
    const { isLoaded } = useAuth();
    const clerk = useClerk();
    const { startHostedAuth } = useHostedAuth();
    const isAnswered = isLoaded && hasAnswer(getClerkInstance());
    const isPending = clerk.session?.status === 'pending';
    const status = useClerkStatus(clerk);
    const isFailed = status === 'error' || (isLoaded && !isAnswered);
    useEffect(() => {
      if (!isAnswered || isPending) return;
      reloaded.delete(getClerkInstance());
      client.bind(clerkPort(clerk, startHostedAuth, held, watchToken));
    }, [isAnswered, isPending, clerk, startHostedAuth]);
    useEffect(() => {
      if (isAnswered) return undefined;
      return retryLoad(() => reload(client, tokenCache), remount, isFailed ? 0 : LOAD_PATIENCE_MS);
    }, [isAnswered, isFailed, remount]);
    return null;
  }

  const renderSdk = (remount: () => void) =>
    createElement(ClerkProvider, {
      publishableKey,
      tokenCache,
      children: createElement(Bridge, { remount }),
    });

  function Provider({ children }: PropsWithChildren) {
    return createElement(Fragment, {}, createElement(Remountable, { render: renderSdk }), children);
  }
  return { client, Provider };
}
