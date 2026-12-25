import * as Network from 'expo-network';
import { trackNetworkConnectivity } from '@baukit/api-runtime';
import { fullJitterBackoffMs } from '@baukit/api-runtime/backoff';
import type { NetworkConnectivity } from '@baukit/async';
import type { OidcSession } from '@baukit/auth-native';

import { SessionUnconfirmedError, type SignInClient } from './sign-in/port';

const RETRY_BACKOFF = { baseDelayMs: 2_000, maxDelayMs: 30_000 };

export interface SessionStartEvents {
  /** The provider confirmed the session, or said that nobody is signed in. */
  readonly onReady: (session: OidcSession | undefined) => void;
  /** An account is remembered, but the provider gave no answer. May come again after a retry. */
  readonly onUnconfirmed: (cause: SessionUnconfirmedError) => void;
  readonly onFailed: (cause: unknown) => void;
  /** Another tab signed in another account. One of the other events follows for its session. */
  readonly onNextAccount: () => void;
}

export interface SessionStart {
  /** Asks the provider at once. Does nothing while a question is open or after the answer. */
  readonly retry: () => void;
  readonly stop: () => void;
}

/** Asks for a retry with growing pauses, as soon as the network returns, and when another tab signs out. */
function providerWait(
  client: Pick<SignInClient, 'subscribe'>,
  onRetry: () => void,
  onSession: (session: OidcSession) => void,
) {
  let retries = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let connectivity: NetworkConnectivity | undefined;
  let unsubscribe: (() => void) | undefined;

  const retryIn = (delayMs: number): void => {
    clearTimeout(timer);
    timer = setTimeout(onRetry, delayMs);
  };

  return {
    begin: (): void => {
      retryIn(fullJitterBackoffMs(retries, RETRY_BACKOFF));
      retries += 1;
      connectivity ??= trackNetworkConnectivity(Network, onRetry);
      unsubscribe ??= client.subscribe((session) => {
        if (session === undefined) {
          retryIn(0);
        } else {
          onSession(session);
        }
      });
    },
    pause: (): void => {
      clearTimeout(timer);
    },
    end: (): void => {
      retries = 0;
      clearTimeout(timer);
      connectivity?.dispose();
      connectivity = undefined;
      unsubscribe?.();
      unsubscribe = undefined;
    },
  };
}

/**
 * Restores the session at the start of the app, and again when another tab signs in another account.
 * While the provider cannot be reached it asks again, with growing pauses and as soon as the network
 * returns.
 */
export function startSession(
  client: Pick<SignInClient, 'initialize' | 'subscribe' | 'subscribeNextAccount'>,
  { onReady, onUnconfirmed, onFailed, onNextAccount }: SessionStartEvents,
): SessionStart {
  let load = () => client.initialize();
  let isOver = false;
  let isAsking = false;

  const wait = providerWait(client, retry, (session) => {
    if (isAsking) return;
    finish(() => {
      onReady(session);
    });
  });
  const unsubscribeNextAccount = client.subscribeNextAccount?.(followNextAccount);

  const stop = (): void => {
    isOver = true;
    unsubscribeNextAccount?.();
    wait.end();
  };

  function finish(report: () => void): void {
    if (isOver) return;
    isOver = true;
    wait.end();
    report();
  }

  const ask = async (): Promise<void> => {
    isAsking = true;
    try {
      const session = await load();
      finish(() => {
        onReady(session);
      });
    } catch (cause) {
      if (cause instanceof SessionUnconfirmedError) {
        if (isOver) return;
        wait.begin();
        onUnconfirmed(cause);
      } else {
        finish(() => {
          onFailed(cause);
        });
      }
    } finally {
      isAsking = false;
    }
  };

  function retry(): void {
    if (isOver || isAsking) return;
    wait.pause();
    void ask();
  }

  function followNextAccount(restore: SignInClient['initialize']): void {
    load = restore;
    if (isAsking) return;
    wait.end();
    isOver = false;
    onNextAccount();
    retry();
  }

  retry();
  return { retry, stop };
}
