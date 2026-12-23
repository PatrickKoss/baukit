import { ignoreFailure } from '@baukit/async';
import type { OAuthInFlightSession, OAuthSessionStorage } from '@baukit/integrations-client';
import { isNonEmptyString, isRecord, parseJson } from '@baukit/type-guards';
import { SuiteFlowError } from './api.js';
import { SUITE_CONNECT_LIMIT_MS } from './connect-limit.js';

/**
 * The storage a connect in flight needs. `KeyValueStore` of `@baukit/data-contracts` and
 * `SecureStoragePort` of `@baukit/auth-native` both fit.
 */
export interface SuiteKeyValuePort {
  get(key: string): Promise<unknown>;
  set(key: string, value: string): Promise<void>;
  delete(key: string): Promise<void>;
}

function isInFlightSession(value: unknown): value is OAuthInFlightSession {
  return (
    isRecord(value) &&
    isNonEmptyString(value['stateNonce']) &&
    isNonEmptyString(value['returnUrl']) &&
    typeof value['createdAt'] === 'number' &&
    Number.isFinite(value['createdAt'])
  );
}

/** The account that started the connection. Every call for one record needs the same `subject`. */
export interface SuiteOAuthRecordOwner {
  readonly product: string;
  readonly subject: string;
}

/** Follows `OAuthSessionCoordinator`, which also refuses a start in the future. */
function isExpired({ createdAt }: OAuthInFlightSession): boolean {
  const elapsed = Date.now() - createdAt;
  return elapsed < 0 || elapsed >= SUITE_CONNECT_LIMIT_MS;
}

/** Native secure stores accept only letters, digits, `.`, `-` and `_` in a key. */
function keySegment(value: string): string {
  return value.replace(/[^A-Za-z0-9-]/g, (unit) => `_${unit.charCodeAt(0).toString(16)}_`);
}

/**
 * Keeps the connect in flight of one account. A record that is unreadable or older than ten minutes
 * is deleted and reads as none, so the next connect starts over. A storage that fails throws
 * `suite_unavailable`. A sign-out keeps the record. Call `deleteSuiteOAuthRecord` when the account is
 * erased.
 */
export function createSuiteOAuthStorage(
  port: SuiteKeyValuePort,
  owner: SuiteOAuthRecordOwner,
): OAuthSessionStorage {
  const key = `${keySegment(owner.product)}.suite.oauth.${keySegment(owner.subject)}`;

  async function checked(operation: () => Promise<void>): Promise<void> {
    try {
      await operation();
    } catch (cause) {
      throw new SuiteFlowError('suite_unavailable', { cause });
    }
  }
  const clear = () => checked(() => port.delete(key));

  return {
    async load() {
      let raw: unknown;
      try {
        raw = await port.get(key);
      } catch {
        await clear();
        return null;
      }
      if (raw === undefined || raw === null) return null;
      const session = typeof raw === 'string' ? parseJson(raw, isInFlightSession) : undefined;
      if (session !== undefined) {
        if (isExpired(session)) {
          await ignoreFailure(
            clear(),
            'the expired record reads as none, and the next load tries again',
          );
          return null;
        }
        const { stateNonce, returnUrl, createdAt } = session;
        return { stateNonce, returnUrl, createdAt };
      }
      await clear();
      return null;
    },
    save: ({ stateNonce, returnUrl, createdAt }) =>
      checked(() => port.set(key, JSON.stringify({ stateNonce, returnUrl, createdAt }))),
    clear,
  };
}

/**
 * Deletes the connect in flight of an erased account. It succeeds when there is none, so an erasure
 * can repeat it. A storage that fails throws `suite_unavailable`.
 */
export function deleteSuiteOAuthRecord(
  port: SuiteKeyValuePort,
  owner: SuiteOAuthRecordOwner,
): Promise<void> {
  return createSuiteOAuthStorage(port, owner).clear();
}
