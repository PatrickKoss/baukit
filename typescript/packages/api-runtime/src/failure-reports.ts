import { withTimeLimit } from '@baukit/async';
import { isRecord } from '@baukit/type-guards';

import { isClerkSessionRefusal } from './clerk-refusal.js';
import { OidcError, type OidcErrorCode } from './oidc-error.js';

const BAD_REQUEST = 400;
const SERVER_ERROR = 500;
const UNAUTHORIZED = 401;
const ANOTHER_TRY: ReadonlySet<number> = new Set([408, 425, 429]);
const REFUSAL_TEXT_MS = 5_000;

/** An answer that is no JSON comes from a login page or a firewall in front of the provider. */
const CONNECTION_ERROR_NAMES: ReadonlySet<unknown> = new Set([
  'AbortError',
  'SyntaxError',
  'TimeLimitError',
]);

const CONNECTION_ERROR_CODES: ReadonlySet<unknown> = new Set(['clerk_offline', 'network_error']);

/**
 * Each engine words a lost request in its own way: Chromium and React Native `Failed to fetch`, `network
 * error` and `Network request failed`, Firefox `NetworkError` and `Error in input stream`, Safari the rest.
 * The Clerk SDK throws a plain `Error` whose message says `Network error at`.
 */
const CONNECTION_ERROR_MESSAGE = new RegExp(
  [
    'network ?error',
    'network request failed',
    'failed to fetch',
    'error in input stream',
    '^load failed',
    'network connection was lost',
    'connection appears to be offline',
    'could not connect to the server',
    'hostname could not be found',
    '^the request timed out',
  ].join('|'),
  'iu',
);

/** Says that an answer is no JSON without quoting it, as the error of the engine does. */
export function notJson(): SyntaxError {
  return new SyntaxError('The answer is not JSON.');
}

function isTemporary(status: number): boolean {
  return status >= SERVER_ERROR || ANOTHER_TRY.has(status);
}

/**
 * The `cause` for the `OidcError` of a refused request. An answer that is no JSON comes from a firewall or
 * the login page of a network, so `FailureReports.report` stays silent about it. The text itself goes nowhere.
 */
export async function refusalCause(
  response: Pick<Response, 'status' | 'json'>,
): Promise<{ readonly cause?: SyntaxError }> {
  if (isTemporary(response.status)) return {};
  try {
    await withTimeLimit(response.json(), REFUSAL_TEXT_MS);
    return {};
  } catch {
    return { cause: notJson() };
  }
}

const UNEXPECTED_ANSWERS: ReadonlySet<OidcErrorCode> = new Set<OidcErrorCode>([
  'invalid_discovery_document',
  'invalid_logout_response',
  'invalid_token_response',
  'issuer_mismatch',
]);

/** The requests whose 401 can mean that the session or its token has ended. */
const SESSION_REQUESTS: ReadonlySet<OidcErrorCode> = new Set<OidcErrorCode>([
  'logout_failed',
  'refresh_failed',
  'userinfo_failed',
]);

const SAFE_WORD = /^\w{1,64}$/u;

function rootOf(cause: unknown): unknown {
  return cause instanceof OidcError && cause.cause !== undefined ? rootOf(cause.cause) : cause;
}

function isClerkError(cause: Record<string, unknown>): boolean {
  return cause['clerkError'] === true;
}

/** A 400 for a code says that the code is used or too old, so the person signs in again. */
function isFault({ code, status }: OidcError): boolean {
  if (UNEXPECTED_ANSWERS.has(code)) return true;
  if (status === undefined || status < BAD_REQUEST || isTemporary(status)) return false;
  if (status === UNAUTHORIZED) return !SESSION_REQUESTS.has(code);
  return !(code === 'token_exchange_failed' && status === BAD_REQUEST);
}

/** Whether the network, an outage of the provider or the end of the session explains the failure. */
function isExpected(cause: unknown): boolean {
  if (cause instanceof OidcError) return !isFault(cause);
  if (!isRecord(cause)) return cause === undefined;
  if (isClerkSessionRefusal(cause)) return true;
  const { name, message, status } = cause;
  if (isClerkError(cause) && typeof status === 'number') return isTemporary(status);
  return (
    CONNECTION_ERROR_NAMES.has(name) ||
    CONNECTION_ERROR_CODES.has(cause['code']) ||
    cause['isTransient'] === true ||
    (typeof message === 'string' && CONNECTION_ERROR_MESSAGE.test(message))
  );
}

function errorCodes(errors: unknown): readonly unknown[] {
  if (!Array.isArray(errors)) return [];
  return errors.map((error: unknown) => (isRecord(error) ? error['code'] : undefined));
}

/** The kind of the error in names, codes and a status, such as `ClerkError api_response_error 400`. */
function describe(cause: unknown): string {
  if (cause instanceof OidcError) {
    const body = cause.cause === undefined ? undefined : 'not_json';
    return ['OidcError', cause.code, cause.status, body]
      .filter((word) => word !== undefined)
      .join(' ');
  }
  if (!isRecord(cause)) return typeof cause;
  const words = isClerkError(cause)
    ? ['ClerkError', cause['code'], cause['status'], ...errorCodes(cause['errors'])]
    : [cause['name']];
  const safe = words.map(String).filter((word) => word !== 'undefined' && SAFE_WORD.test(word));
  return safe.length === 0 ? 'Error' : safe.join(' ');
}

/** `    at load (https://host/app.js:1:2)` in Chromium and Hermes, `load@https://…` in Firefox and Safari. */
const STACK_FRAME = /^\s*at |^[\w$.<>/*[\] ]{0,200}@[a-z][a-z+.-]*:\S+:\d+:\d+$/u;

/** A script inside the page has the address of the page, whose query can hold a code. */
const ADDRESS_QUERY = /(:\/\/[^\s?#]*)[?#].*?(:\d+:\d+\)?)?$/u;

function stackFrames(cause: unknown): readonly string[] {
  const stack = isRecord(cause) ? cause['stack'] : undefined;
  if (typeof stack !== 'string') return [];
  return stack
    .split('\n')
    .filter((line) => STACK_FRAME.test(line))
    .map((line) => line.replace(ADDRESS_QUERY, '$1$2'));
}

/**
 * Tells its listeners about failures that a client hides behind its retries and that neither the network
 * nor a sign-out explains. Each distinct failure is told once. The error holds only names, codes, a
 * status and the places in the code, because a message can contain a token or an address.
 */
export class FailureReports {
  private readonly listeners = new Set<(failure: Error) => void>();
  private readonly told = new Set<string>();

  public readonly subscribe = (listener: (failure: Error) => void): (() => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };

  /** Reports the failure of `work`, which ends as it would without this. */
  public readonly watch = async <Value>(work: Promise<Value>): Promise<Value> => {
    try {
      return await work;
    } catch (cause) {
      this.report(cause);
      throw cause;
    }
  };

  public readonly report = (failure: unknown): void => {
    const cause = rootOf(failure);
    if (!isExpected(cause)) this.tell(cause);
  };

  /**
   * Reports a refused request also when its answer is no JSON, a 400 for a code and a 401. For a client that
   * knows that the session did not end. A status that asks for another try stays silent.
   */
  public readonly reportRefusal = (refusal: OidcError): void => {
    const { status } = refusal;
    if (status !== undefined && status >= BAD_REQUEST && !isTemporary(status)) this.tell(refusal);
  };

  private tell(cause: unknown): void {
    const name = describe(cause);
    const frames = stackFrames(cause);
    const kind = `${name} ${frames[0] ?? ''}`;
    if (this.listeners.size === 0 || this.told.has(kind)) return;
    this.told.add(kind);
    const report = new Error('The sign-in client got a failure that it did not expect.');
    report.name = name;
    report.stack = [`${name}: ${report.message}`, ...frames].join('\n');
    for (const listener of this.listeners) {
      try {
        listener(report);
      } catch {
        // A listener cannot stop the next attempt.
      }
    }
  }
}
