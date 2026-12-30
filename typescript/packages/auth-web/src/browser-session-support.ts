import { isRecord } from '@baukit/type-guards';

import {
  browserOidcEnvironment,
  type OidcClientConfig,
  type OidcClientEnvironment,
} from './oidc-client.js';
import {
  sessionExpiredEvent,
  type ErasedProfile,
  type SessionAccount,
  type SessionExpiredEvent,
  type SessionExpiredReason,
} from './session-events.js';

export interface BrowserSessionClientConfig extends OidcClientConfig {
  /** Origin (and optional base path) of the backend that mounts `/auth/session`. */
  readonly apiBaseUrl: string;
  /** Defaults to 30 seconds. */
  readonly refreshLeewaySeconds?: number;
  /** Where the provider returns from its sign-out page. Defaults to `redirectUri`. */
  readonly postLogoutRedirectUri?: string;
}

/** The part of the Web Locks API the session client needs. */
export interface SessionLocks {
  request<T>(name: string, callback: () => Promise<T>): Promise<T>;
}

/** The part of `BroadcastChannel` the session client needs. */
export interface SessionChannel {
  postMessage(message: unknown): void;
  subscribe(listener: (message: unknown) => void): void;
  close(): void;
}

export interface BrowserSessionEnvironment extends OidcClientEnvironment {
  /** Without locks, tabs may refresh concurrently and the backend grace window absorbs it. */
  readonly locks?: SessionLocks;
  readonly openChannel?: (name: string) => SessionChannel;
}

/** What the backend returns from `exchange` and `refresh`. */
export interface IssuedSession {
  readonly accessToken: string;
  /** Epoch milliseconds by the server clock. */
  readonly expiresAt: number;
  /** Seconds until expiry, measured from when the response was sent. */
  readonly expiresIn?: number;
  readonly subject: string;
}

export interface MemoryToken extends IssuedSession {
  readonly receivedAt: number;
}

/** Sign-in state kept in localStorage beside a session counter. It holds no token. */
export interface AccountHint {
  readonly subject: string;
  /** Epoch milliseconds. */
  readonly signedInAt: number;
}

/** Why no account is signed in. */
export type SignedOutReason = Exclude<SessionExpiredReason, 'account_changed'>;

export type SignedOutCause = SignedOutReason | 'cleared';

export interface SignedOutMessage {
  readonly type: 'signed-out';
  readonly cause: SignedOutCause;
  /** The profile that ended the session. Tabs of an older version ignore it. */
  readonly erased?: ErasedProfile;
}

export type SessionMessage = (({ readonly type: 'session' } & IssuedSession) | SignedOutMessage) & {
  /** The sign-in that the message is about. Tabs of an older version do not send it. */
  readonly generation?: number;
};

const SIGNED_OUT_CAUSES: readonly string[] = [
  'refresh_rejected',
  'signed_out',
  'profile_erased',
  'cleared',
];

function isSignedOutCause(value: string): value is SignedOutCause {
  return SIGNED_OUT_CAUSES.includes(value);
}

export function isIssuedSession(value: unknown): value is IssuedSession {
  return (
    isRecord(value) &&
    typeof value['accessToken'] === 'string' &&
    value['accessToken'].length > 0 &&
    typeof value['expiresAt'] === 'number' &&
    Number.isFinite(value['expiresAt']) &&
    isOptionalLifetime(value['expiresIn']) &&
    typeof value['subject'] === 'string' &&
    value['subject'].length > 0
  );
}

function isOptionalLifetime(value: unknown): boolean {
  return value === undefined || (typeof value === 'number' && Number.isFinite(value) && value >= 0);
}

/** Expiry in local epoch milliseconds, from `expiresIn` when the server sent it. */
export function localExpiry(session: IssuedSession, receivedAt: number): number {
  return session.expiresIn === undefined
    ? session.expiresAt
    : receivedAt + session.expiresIn * 1000;
}

export function readSessionMessage(value: unknown): SessionMessage | undefined {
  if (!isRecord(value)) {
    return undefined;
  }
  const generation = readGeneration(value['generation']);
  if (value['type'] === 'session' && isIssuedSession(value)) {
    return {
      type: 'session',
      accessToken: value.accessToken,
      expiresAt: value.expiresAt,
      subject: value.subject,
      ...generation,
    };
  }
  const cause = value['cause'];
  if (value['type'] === 'signed-out' && typeof cause === 'string') {
    const erased = readErasedProfile(value['erased']);
    return isSignedOutCause(cause)
      ? { type: 'signed-out', cause, ...(erased === undefined ? {} : { erased }), ...generation }
      : undefined;
  }
  return undefined;
}

function readGeneration(value: unknown): Pick<SessionMessage, 'generation'> {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0
    ? { generation: value }
    : {};
}

/**
 * An erasure goes out as `cleared`. A tab of an older version erases its own last profile on
 * `profile_erased`, which can be another one than the erased profile.
 */
export function signedOutMessage(
  reason: SignedOutReason,
  erased?: ErasedProfile,
): SignedOutMessage {
  if (reason !== 'profile_erased') return { type: 'signed-out', cause: reason };
  return { type: 'signed-out', cause: 'cleared', ...(erased === undefined ? {} : { erased }) };
}

/** Reports an erasure only when the message names the profile. The sending tab erases its data. */
export function signedOutEvent({ cause, erased }: SignedOutMessage): SessionExpiredEvent {
  if (erased !== undefined) return sessionExpiredEvent('profile_erased', erased);
  const isUnnamed = cause === 'cleared' || cause === 'profile_erased';
  return sessionExpiredEvent(isUnnamed ? 'signed_out' : cause);
}

export function readErasedProfile(value: unknown): ErasedProfile | undefined {
  if (!isRecord(value)) return undefined;
  const profileId = readText(value['profileId']);
  const account = readSessionAccount(value['account']);
  if (profileId === undefined && account === undefined) return undefined;
  return {
    ...(profileId === undefined ? {} : { profileId }),
    ...(account === undefined ? {} : { account }),
  };
}

export function readSessionAccount(value: unknown): SessionAccount | undefined {
  if (!isRecord(value)) return undefined;
  const issuer = readText(value['issuer']);
  const subject = readText(value['subject']);
  const tokenId = readText(value['tokenId']);
  const tokenIssuedAt = value['tokenIssuedAt'];
  if (issuer === undefined || subject === undefined || tokenId === undefined) return undefined;
  if (typeof tokenIssuedAt !== 'number' || !Number.isSafeInteger(tokenIssuedAt)) return undefined;
  const sessionId = readText(value['sessionId']);
  const session = sessionId === undefined ? {} : { sessionId };
  return { issuer, subject, tokenIssuedAt, tokenId, ...session };
}

function readText(value: unknown): string | undefined {
  return typeof value === 'string' && value !== '' ? value : undefined;
}

export function readAccountHint(raw: string | null): AccountHint | undefined {
  const value = readStoredJson(raw);
  if (!isRecord(value)) return undefined;
  const subject = readText(value['subject']);
  const signedInAt = value['signedInAt'];
  return subject !== undefined && typeof signedInAt === 'number' && Number.isFinite(signedInAt)
    ? { subject, signedInAt }
    : undefined;
}

export function readStoredJson(raw: string | null): unknown {
  if (raw === null) return undefined;
  try {
    return JSON.parse(raw) as unknown;
  } catch {
    return undefined;
  }
}

/** Accepts only http(s) navigation targets from the logout response. */
export function readEndSessionUrl(value: unknown): string | undefined {
  if (!isRecord(value) || typeof value['endSessionUrl'] !== 'string') {
    return undefined;
  }
  try {
    const url = new URL(value['endSessionUrl']);
    return url.protocol === 'https:' || url.protocol === 'http:' ? url.toString() : undefined;
  } catch {
    return undefined;
  }
}

/**
 * What `BrowserSessionClient` uses of the page when it gets no environment. Spread it to replace one part,
 * such as `fetch`. Call it only in a browser.
 */
export function browserSessionEnvironment(): BrowserSessionEnvironment {
  const base = browserOidcEnvironment();
  const lockManager = typeof navigator === 'undefined' ? undefined : navigator.locks;
  return {
    ...base,
    ...(lockManager === undefined
      ? {}
      : {
          locks: {
            request: <T>(name: string, callback: () => Promise<T>) =>
              lockManager.request(name, callback),
          },
        }),
    ...(typeof BroadcastChannel === 'function' ? { openChannel: openBroadcastChannel } : {}),
  };
}

function openBroadcastChannel(name: string): SessionChannel {
  const channel = new BroadcastChannel(name);
  return {
    postMessage: (message) => {
      channel.postMessage(message);
    },
    subscribe: (listener) => {
      channel.addEventListener('message', (event: MessageEvent<unknown>) => {
        listener(event.data);
      });
    },
    close: () => {
      channel.close();
    },
  };
}

/** Whether one of the `current` subjects is known and is not `subject`. */
export function isOtherSubject(
  subject: string | undefined,
  ...current: readonly (string | undefined)[]
): boolean {
  return current.some((other) => other !== undefined && other !== subject);
}
