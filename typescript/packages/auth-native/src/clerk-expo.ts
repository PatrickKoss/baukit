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
import { ignoreFailure } from '@baukit/async';
import { isRecord } from '@baukit/type-guards';
import type { SecureStoragePort } from './index.js';
import { ClerkNativeClient, type ClerkNativePort } from './clerk.js';
import { isClerkSignedOutError } from './clerk-refusal.js';

/** A load that takes longer than this gets a second attempt beside it. */
const LOAD_PATIENCE_MS = 10_000;
/** Half of the wait is fixed and half is random, so the waits grow from 1 s to 30 s. */
const HALF_WAIT = { baseDelayMs: 1_000, maxDelayMs: 15_000 };
/** The SDK takes over a finished load only on a new mount, and only after it cleaned up the old one. */
const REMOUNT_DELAY_MS = 50;

function hasId(value: unknown): boolean {
  return isRecord(value) && typeof value['id'] === 'string' && value['id'] !== '';
}

/** The SDK also counts as loaded with empty objects of its own. Only what Clerk sent has an ID. */
function isAnsweredByClerk(sdk: unknown): boolean {
  if (!isRecord(sdk)) return false;
  const environment = sdk['environment'];
  return hasId(sdk['client']) || (isRecord(environment) && hasId(environment['displayConfig']));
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

function clerkPort(
  clerk: Clerk,
  startHostedAuth: ReturnType<typeof useHostedAuth>['startHostedAuth'],
  held: HeldSession,
): ClerkNativePort {
  return {
    subject: () => clerk.user?.id ?? held.session?.user.id,
    getToken: async (skipCache) =>
      (await (clerk.session ?? held.session)?.getToken({ skipCache })) ?? null,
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
    await sdk.load({ standardBrowser: false });
    if (isAnsweredByClerk(sdk)) return true;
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

  function Bridge({ remount }: { readonly remount: () => void }) {
    const { isLoaded } = useAuth();
    const clerk = useClerk();
    const { startHostedAuth } = useHostedAuth();
    const isAnswered = isLoaded && isAnsweredByClerk(getClerkInstance());
    const status = useClerkStatus(clerk);
    const isFailed = status === 'error' || (isLoaded && !isAnswered);
    useEffect(() => {
      if (isAnswered) client.bind(clerkPort(clerk, startHostedAuth, held));
    }, [isAnswered, clerk, startHostedAuth]);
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
