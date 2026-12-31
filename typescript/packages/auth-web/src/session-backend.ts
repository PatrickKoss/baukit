import type { AuthorizationCallback } from './oidc-client.js';
import type { BrowserSessionEnvironment, IssuedSession } from './browser-session-support.js';
import { isRetryableStatus } from './logout-request.js';
import { refusalCause, type FailureReports } from '@baukit/api-runtime/failure-reports';
import { OidcError, type OidcErrorCode } from '@baukit/api-runtime/oidc-error';
import { requiredUrl } from './oidc-helpers.js';
import type { HeldReturnPage } from './return-page.js';
import {
  readExchangedSession,
  readUnauthorized,
  readIssuedSession,
  type ExchangedSession,
  type SessionEnd,
} from './session-response.js';
import { withAbort } from './session-turns.js';

export const BROWSER_SESSION_PATH = '/auth/session';
export const BROWSER_SESSION_HEADER = 'X-Baukit-Session';

const HTTP_UNAUTHORIZED = 401;
/** The refresh POST is aborted after this long so a hanging backend cannot hold the refresh lock. */
export const REFRESH_TIMEOUT_MS = 10_000;
/** As long as one logout attempt: the backend can wait for its lock and then for the identity provider. */
const EXCHANGE_TIMEOUT_MS = 20_000;

/** The `/auth/session` routes. Their answers set or delete the HttpOnly cookie. */
export class SessionBackend {
  private readonly baseUrl: string;

  public constructor(
    apiBaseUrl: string,
    private readonly fetch: BrowserSessionEnvironment['fetch'],
    private readonly failures: Pick<FailureReports, 'report' | 'reportRefusal'>,
  ) {
    this.baseUrl = `${requiredUrl(apiBaseUrl, 'API base URL').replace(/\/+$/u, '')}${BROWSER_SESSION_PATH}`;
  }

  /** Redeems the code. `onAnswer` runs when the backend answered, also with an error. */
  public exchange(
    callback: AuthorizationCallback,
    onAnswer: () => void,
  ): Promise<ExchangedSession> {
    return withAbort(EXCHANGE_TIMEOUT_MS, async (signal) => {
      const failed = () => new OidcError('token_exchange_failed');
      const response = await this.post('exchange', signal, callback).catch(() => {
        throw failed();
      });
      onAnswer();
      if (!response.ok) throw await this.refused('token_exchange_failed', response);
      return this.readSession(readExchangedSession(response), signal, failed);
    });
  }

  /** Resolves the reason when the backend says that the session ended. */
  public refresh(): Promise<IssuedSession | SessionEnd> {
    return withAbort<IssuedSession | SessionEnd>(REFRESH_TIMEOUT_MS, async (signal) => {
      const failed = () => new OidcError('refresh_failed', { retryable: true });
      const response = await this.post('refresh', signal).catch(() => {
        throw failed();
      });
      if (response.status === HTTP_UNAUTHORIZED) {
        return this.unauthorized('refresh_failed', response);
      }
      if (!response.ok) {
        throw await this.refused('refresh_failed', response, isRetryableStatus(response.status));
      }
      return this.readSession(readIssuedSession(response), signal, failed);
    });
  }

  /** A backend from before this route answers 404, and the sign-in goes on without the page. */
  public async holdReturnPage(page: HeldReturnPage, signal: AbortSignal): Promise<boolean> {
    return (await this.post('return', signal, page)).ok;
  }

  public async logout(signal: AbortSignal): Promise<Response> {
    const response = await this.post('logout', signal);
    if (!response.ok) await this.refused('logout_failed', response);
    return response;
  }

  /** Says why the session ended. The listeners hear about a 401 that is not from the session routes. */
  private async unauthorized(code: OidcErrorCode, response: Response): Promise<SessionEnd> {
    const { reason, foreign } = await readUnauthorized(response);
    if (foreign !== undefined) {
      this.failures.reportRefusal(new OidcError(code, { status: response.status, ...foreign }));
    }
    return reason;
  }

  /** The error for a refused request, which the listeners hear about unless it was to be expected. */
  private async refused(
    code: OidcErrorCode,
    response: Response,
    retryable = false,
  ): Promise<OidcError> {
    const { status } = response;
    if (status === HTTP_UNAUTHORIZED) {
      await this.unauthorized(code, response);
      return new OidcError(code, { status });
    }
    const error = new OidcError(code, {
      status,
      retryable,
      ...(await refusalCause(response)),
    });
    this.failures.reportRefusal(error);
    return error;
  }

  private readSession<Session extends IssuedSession>(
    session: Promise<Session>,
    signal: AbortSignal,
    failed: () => OidcError,
  ): Promise<Session> {
    return session.catch((error: unknown) => {
      if (signal.aborted) throw failed();
      this.failures.report(error);
      throw error;
    });
  }

  private post(endpoint: string, signal: AbortSignal, body?: object): Promise<Response> {
    return this.fetch(`${this.baseUrl}/${endpoint}`, {
      method: 'POST',
      signal,
      credentials: 'include',
      cache: 'no-store',
      headers:
        body === undefined
          ? { [BROWSER_SESSION_HEADER]: '1' }
          : { [BROWSER_SESSION_HEADER]: '1', 'content-type': 'application/json' },
      ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    });
  }
}
