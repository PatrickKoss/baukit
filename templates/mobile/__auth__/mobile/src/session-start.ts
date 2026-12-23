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
}

export interface SessionStart {
  /** Asks the provider at once. Does nothing while a question is open or after the answer. */
  readonly retry: () => void;
  readonly stop: () => void;
}

/**
 * Restores the session at the start of the app. While the provider cannot be reached it asks again, with
 * growing pauses and as soon as the network returns.
 */
export function startSession(
  client: Pick<SignInClient, 'initialize' | 'subscribe'>,
  { onReady, onUnconfirmed, onFailed }: SessionStartEvents,
): SessionStart {
  let isOver = false;
  let isAsking = false;
  let retries = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let connectivity: NetworkConnectivity | undefined;
  let unsubscribe: (() => void) | undefined;

  const stop = (): void => {
    isOver = true;
    clearTimeout(timer);
    connectivity?.dispose();
    unsubscribe?.();
  };

  const finish = (report: () => void): void => {
    if (isOver) return;
    stop();
    report();
  };

  const waitForProvider = (cause: SessionUnconfirmedError): void => {
    if (isOver) return;
    timer = setTimeout(retry, fullJitterBackoffMs(retries, RETRY_BACKOFF));
    retries += 1;
    connectivity ??= trackNetworkConnectivity(Network, retry);
    unsubscribe ??= client.subscribe(followOtherTab);
    onUnconfirmed(cause);
  };

  const ask = async (): Promise<void> => {
    isAsking = true;
    try {
      const session = await client.initialize();
      finish(() => {
        onReady(session);
      });
    } catch (cause) {
      if (cause instanceof SessionUnconfirmedError) {
        waitForProvider(cause);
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
    clearTimeout(timer);
    void ask();
  }

  /** Another tab can sign the account out or another one in while this one waits. */
  function followOtherTab(session: OidcSession | undefined): void {
    if (isAsking) return;
    if (session === undefined) {
      retry();
      return;
    }
    finish(() => {
      onReady(session);
    });
  }

  retry();
  return { retry, stop };
}
