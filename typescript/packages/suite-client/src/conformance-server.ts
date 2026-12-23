import { isNonEmptyString } from '@baukit/type-guards';

export interface SuiteConformanceAccount {
  readonly subject: string;
  /** The network of the page sends it as `Authorization: Bearer <token>`. */
  readonly token: string;
  readonly displayName: string;
}

export const ACCOUNT_A: SuiteConformanceAccount = {
  subject: 'conformance-a',
  token: 'conformance-token-a',
  displayName: 'Conformance Ada',
};
export const ACCOUNT_B: SuiteConformanceAccount = {
  subject: 'conformance-b',
  token: 'conformance-token-b',
  displayName: 'Conformance Ben',
};
export const APPROVED_URL = 'https://alpha.example/suite/links/callback';
export const APPROVAL = 'POST /suite/authorizations';
export const COMPLETION = 'POST /suite/links/requests/conformance-request/complete';
export const PREVIEW = 'GET /suite/authorizations/preview';

const LINK = {
  id: 'conformance-link',
  peerApp: 'beta',
  role: 'initiator',
  remoteLinkId: 'conformance-remote',
  remoteDisplayName: null,
  status: 'active',
  sends: [],
  receives: [],
  shareXp: false,
  rewardMode: 'native',
  deliveryHealth: 'healthy',
  consecutiveFailures: 0,
  lastDeliveryAt: null,
  lastFailureAt: null,
  lastFailureCode: null,
  lastReceivedAt: null,
  replayEarliest: '2026-01-01',
  createdAt: '2026-01-01T00:00:00Z',
  updatedAt: '2026-01-01T00:00:00Z',
};

interface ReceivedRequest {
  readonly token: string | null;
  readonly route: string;
}

/** The suite routes of a product API, in memory. It can hold back the answer to one route. */
export class ConformanceServer {
  readonly #received: ReceivedRequest[] = [];
  #refused: string | undefined;
  #held: { readonly route: string; readonly released: Promise<void> } | undefined;

  public constructor(private readonly options: { readonly autoApproveForA: boolean }) {}

  /** The token is read here, so a request counts for the account whose token it really carries. */
  public readonly fetch = async (
    input: string | URL | Request,
    init?: RequestInit,
  ): Promise<Response> => {
    const request =
      input instanceof Request
        ? new Request(input, init)
        : new Request(new URL(input, 'https://suite.invalid'), init);
    const { pathname } = new URL(request.url);
    const route = `${request.method} ${pathname.slice(Math.max(pathname.indexOf('/suite/'), 0))}`;
    const token = request.headers.get('authorization')?.replace(/^Bearer /u, '');
    this.#received.push({ token: isNonEmptyString(token) ? token : null, route });
    if (this.#held?.route === route) await this.#held.released;
    return this.#answer(route, token);
  };

  /** Answers `route` with a 409 from now on. */
  public refuse(route: string): void {
    this.#refused = route;
  }

  /** Returns the function that lets the answer go. */
  public hold(route: string): () => void {
    let release = (): void => undefined;
    const released = new Promise<void>((resolve) => {
      release = resolve;
    });
    this.#held = { route, released };
    return release;
  }

  public count(route: string, account: SuiteConformanceAccount): number {
    return this.#received.filter(
      (request) => request.route === route && request.token === account.token,
    ).length;
  }

  /** Every request that changes something and does not carry the token of `account`. */
  public writesOfOthers(account: SuiteConformanceAccount): readonly string[] {
    return this.#received
      .filter(({ token, route }) => token !== account.token && !route.startsWith('GET '))
      .map(({ route }) => route);
  }

  #answer(route: string, token: string | undefined): Response {
    if (route === this.#refused)
      return Response.json(
        { error: { code: 'suite_link_account_mismatch', message: 'refused' } },
        { status: 409 },
      );
    switch (route) {
      case PREVIEW:
        return Response.json({
          peer: 'Alpha',
          authorizerSends: [],
          initiatorSends: [],
          existingLink: false,
          autoApprove: this.options.autoApproveForA && token === ACCOUNT_A.token,
          hintMismatch: false,
        });
      case APPROVAL:
        return Response.json({ redirectUrl: APPROVED_URL });
      case COMPLETION:
        return Response.json(LINK);
      case 'GET /suite/links':
      case 'GET /suite/peers':
        return Response.json([]);
      default:
        return Response.json({ error: { code: 'not_found', message: route } }, { status: 404 });
    }
  }
}
