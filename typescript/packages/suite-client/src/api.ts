import { hasErrorCode } from '@baukit/type-guards';
import {
  isAuthorizationPreview,
  isSuiteDeliveries,
  isSuiteLink,
  isSuiteLinks,
  isSuiteLinkStart,
  isSuitePeers,
  isSuiteRedirect,
  parseSuiteResponse,
  type SuiteLinkStart,
  type SuiteRedirect,
} from './responses.js';
export type RewardMode = 'native' | 'source_xp' | 'off';
export type DeliveryHealth = 'healthy' | 'degraded' | 'needs_attention' | 'disabled';
export interface SuiteLink {
  readonly id: string;
  readonly peerApp: string;
  readonly role: 'initiator' | 'authorizer';
  readonly remoteLinkId: string;
  readonly remoteDisplayName: string | null;
  readonly status: 'active' | 'needs_attention' | 'revoked';
  readonly sends: readonly string[];
  readonly receives: readonly string[];
  readonly shareXp: boolean;
  readonly rewardMode: RewardMode;
  readonly deliveryHealth: DeliveryHealth;
  readonly consecutiveFailures: number;
  readonly lastDeliveryAt: string | null;
  readonly lastFailureAt: string | null;
  readonly lastFailureCode: string | null;
  readonly lastReceivedAt: string | null;
  readonly replayEarliest: string;
  readonly createdAt: string;
  readonly updatedAt: string;
}
export interface SuitePeer {
  readonly id: string;
  readonly displayName: string;
  readonly scheme: string;
  readonly webUrl: string;
  readonly shareXpAvailable: boolean;
  readonly sends: readonly string[];
  readonly receives: readonly string[];
  readonly rewardModes: readonly RewardMode[];
  readonly link: string | null;
}
export interface AuthorizationPreview {
  readonly peer: string;
  readonly authorizerSends: readonly string[];
  readonly initiatorSends: readonly string[];
  readonly existingLink: boolean;
  readonly autoApprove: boolean;
  readonly hintMismatch: boolean;
}
export interface AuthorizationInput {
  readonly client: string;
  readonly state: string;
  readonly codeChallenge: string;
  readonly hint?: string;
}
export interface AuthorizationApproval extends AuthorizationInput {
  /** Nobody clicked. The server then refuses a hint that does not name the signed-in account. */
  readonly automatic?: true;
}
export interface SuiteDelivery {
  readonly jobId: string;
  readonly linkId: string;
  readonly eventType: string | null;
  readonly status: 'pending' | 'running' | 'succeeded' | 'failed' | 'cancelled';
  readonly attemptCount: number;
  readonly lastFailureCode: string | null;
  readonly createdAt: string;
  readonly updatedAt: string;
}
export interface SuiteRequestOptions {
  /**
   * Sends the request although network failures hold the origin. Set it for a press on "Try again",
   * never for a load that a timer or an app resume starts. It is the option of the same name of the
   * `fetch` of `@baukit/api-runtime`.
   */
  readonly passNetworkHold?: boolean;
}
/**
 * Supply the product's authenticated, JSON-decoding HTTP transport. Return the decoded body
 * untyped; SuiteClient validates every response and throws SuiteResponseError on a mismatch.
 */
export interface SuiteTransport {
  /**
   * The transport rejects a request instead of sending it with the token of another account than the
   * one that was signed in at the call. `suiteFetchTransport` takes this from the `fetch` of
   * `@baukit/api-runtime`. A transport of your own has to keep that promise itself.
   */
  readonly accountBound: true;
  /** Hand `options` on to `fetch`. */
  request(
    method: 'GET' | 'POST' | 'PATCH' | 'DELETE',
    path: string,
    body?: unknown,
    options?: SuiteRequestOptions,
  ): Promise<unknown>;
}
/** Whether the account that a client or runtime was built for is still signed in. */
export type SuiteIdentityCheck = () => boolean | Promise<boolean>;

export class SuiteFlowError extends Error {
  public readonly details: unknown;
  public constructor(
    public readonly code: string,
    options: ErrorOptions & { readonly details?: unknown } = {},
  ) {
    super(code, options);
    this.details = options.details;
  }
}
export type SuiteJsonValue =
  | null
  | boolean
  | number
  | string
  | readonly SuiteJsonValue[]
  | { readonly [key: string]: SuiteJsonValue };
export type SuiteErrorDetails = Readonly<Record<string, SuiteJsonValue>>;

export function suiteErrorDetails(error: unknown): SuiteErrorDetails | undefined {
  if (!(error instanceof Error) || !('details' in error)) return undefined;
  const details: unknown = error.details;
  return isJsonObject(details) ? details : undefined;
}
function isJsonObject(value: unknown): value is SuiteErrorDetails {
  return (
    typeof value === 'object' &&
    value !== null &&
    !Array.isArray(value) &&
    Object.values(value).every(isJsonValue)
  );
}
function isJsonValue(value: unknown): value is SuiteJsonValue {
  return (
    value === null ||
    typeof value === 'string' ||
    typeof value === 'boolean' ||
    (typeof value === 'number' && Number.isFinite(value)) ||
    (Array.isArray(value) ? value.every(isJsonValue) : isJsonObject(value))
  );
}

export function suiteErrorCode(error: unknown): string {
  if (error instanceof Error && 'code' in error && typeof error.code === 'string')
    return error.code;
  return 'suite_unavailable';
}
interface SuiteQuestion {
  readonly method: 'GET' | 'POST' | 'PATCH' | 'DELETE';
  readonly path: string;
  readonly body?: unknown;
}
const linkPath = (id: string) => `/suite/links/${encodeURIComponent(id)}`;
/**
 * The suite API for one account. Once `isCurrent` answers `false`, a request is not sent and an
 * answer is dropped. Both then fail with `unauthenticated`, except for a `profile_erased` answer.
 */
export class SuiteClient {
  public constructor(
    private readonly transport: SuiteTransport,
    private readonly isCurrent: SuiteIdentityCheck,
  ) {}
  /**
   * The same client for a press of a person. Each of its requests goes out although network failures
   * hold the origin. Never use it for a request that a timer, a page load or an app resume starts.
   */
  public forPress(): SuiteClient {
    const { transport } = this;
    return new SuiteClient(
      {
        accountBound: transport.accountBound,
        request: (method, path, body) =>
          transport.request(method, path, body, { passNetworkHold: true }),
      },
      this.isCurrent,
    );
  }
  public async isCurrentIdentity(): Promise<boolean> {
    return this.isCurrent();
  }
  private async requireCurrentIdentity(): Promise<void> {
    if (!(await this.isCurrent())) throw new SuiteFlowError('unauthenticated');
  }
  private async request(
    method: 'GET' | 'POST' | 'PATCH' | 'DELETE',
    path: string,
    body?: unknown,
    options?: SuiteRequestOptions,
  ): Promise<unknown> {
    await this.requireCurrentIdentity();
    try {
      const answer = await (options === undefined
        ? this.transport.request(method, path, body)
        : this.transport.request(method, path, body, options));
      await this.requireCurrentIdentity();
      return answer;
    } catch (error) {
      if (!hasErrorCode(error, 'profile_erased')) await this.requireCurrentIdentity();
      throw error;
    }
  }
  private async call<T>(
    guard: (value: unknown) => value is T,
    method: 'GET' | 'POST' | 'PATCH' | 'DELETE',
    path: string,
    body?: unknown,
  ): Promise<T> {
    return this.ask(guard, { method, path, body });
  }
  private async ask<T>(
    guard: (value: unknown) => value is T,
    { method, path, body }: SuiteQuestion,
    options?: SuiteRequestOptions,
  ): Promise<T> {
    const response = await this.request(method, path, body, options);
    return parseSuiteResponse(`${method} ${path.split('?')[0] ?? path}`, response, guard);
  }
  private async send(method: 'POST' | 'DELETE', path: string, body?: unknown): Promise<void> {
    await this.request(method, path, body);
  }
  public peers(options?: SuiteRequestOptions): Promise<readonly SuitePeer[]> {
    return this.ask(isSuitePeers, { method: 'GET', path: '/suite/peers' }, options);
  }
  public list(options?: SuiteRequestOptions): Promise<readonly SuiteLink[]> {
    return this.ask(isSuiteLinks, { method: 'GET', path: '/suite/links' }, options);
  }
  public get(id: string): Promise<SuiteLink> {
    return this.call(isSuiteLink, 'GET', linkPath(id));
  }
  public start(input: {
    readonly peerApp: string;
    readonly returnUrl: string;
    readonly stateNonce: string;
  }): Promise<SuiteLinkStart> {
    return this.call(isSuiteLinkStart, 'POST', '/suite/links', input);
  }
  public complete(
    requestId: string,
    code: string,
    options?: SuiteRequestOptions,
  ): Promise<SuiteLink> {
    const path = `/suite/links/requests/${encodeURIComponent(requestId)}/complete`;
    return this.ask(isSuiteLink, { method: 'POST', path, body: { code } }, options);
  }
  public preview(
    client: string,
    hint?: string,
    hintDomain?: string,
    options?: SuiteRequestOptions,
  ): Promise<AuthorizationPreview> {
    const query = new URLSearchParams({ client });
    if (hint !== undefined) query.set('hint', hint);
    if (hintDomain !== undefined) query.set('hint_domain', hintDomain);
    const path = `/suite/authorizations/preview?${query.toString()}`;
    return this.ask(isAuthorizationPreview, { method: 'GET', path }, options);
  }
  public authorize(
    input: AuthorizationApproval,
    options?: SuiteRequestOptions,
  ): Promise<SuiteRedirect> {
    const path = '/suite/authorizations';
    return this.ask(isSuiteRedirect, { method: 'POST', path, body: input }, options);
  }
  public deny(input: { readonly client: string; readonly state: string }): Promise<SuiteRedirect> {
    return this.call(isSuiteRedirect, 'POST', '/suite/authorizations/deny', input);
  }
  public update(
    id: string,
    input: { readonly shareXp?: boolean; readonly rewardMode?: RewardMode },
  ): Promise<SuiteLink> {
    return this.call(isSuiteLink, 'PATCH', linkPath(id), input);
  }
  public disconnect(id: string): Promise<void> {
    return this.send('DELETE', linkPath(id));
  }
  public test(id: string): Promise<void> {
    return this.send('POST', `${linkPath(id)}/test`);
  }
  public reenable(id: string): Promise<SuiteLink> {
    return this.call(isSuiteLink, 'POST', `${linkPath(id)}/reenable`);
  }
  public replay(id: string, since: string): Promise<void> {
    return this.send('POST', `${linkPath(id)}/replay`, { since });
  }
  public deliveries(id: string): Promise<readonly SuiteDelivery[]> {
    return this.call(isSuiteDeliveries, 'GET', `${linkPath(id)}/deliveries`);
  }
}
