import type { OAuthInFlightSession, OAuthSessionStorage } from '@baukit/integrations-client';
import {
  createSuiteRuntime,
  SuiteFlowError,
  type AuthorizationPreview,
  type SuiteLink,
  type SuitePeer,
  type SuiteRuntime,
  type SuiteRuntimeOptions,
} from '../index.js';

export const ORIGIN = 'https://alpha.example';
export const AUTHORIZE_QUERY = 'client=alpha&state=state&code_challenge=challenge';
export const AUTHORIZE_PATH = `/suite/authorize?${AUTHORIZE_QUERY}`;

export const link: SuiteLink = {
  id: 'link',
  peerApp: 'beta',
  role: 'initiator',
  remoteLinkId: 'remote',
  remoteDisplayName: 'User',
  status: 'active',
  sends: [],
  receives: [],
  shareXp: true,
  rewardMode: 'native',
  deliveryHealth: 'healthy',
  consecutiveFailures: 0,
  lastDeliveryAt: null,
  lastFailureAt: null,
  lastFailureCode: null,
  lastReceivedAt: null,
  replayEarliest: '2025-10-07',
  createdAt: '2026-10-07T00:00:00Z',
  updatedAt: '2026-10-07T00:00:00Z',
};

export const peer: SuitePeer = {
  id: 'beta',
  displayName: 'Beta',
  scheme: 'beta',
  webUrl: 'https://beta.example',
  shareXpAvailable: true,
  sends: [],
  receives: [],
  rewardModes: ['native'],
  link: 'link',
};

export const preview: AuthorizationPreview = {
  peer: 'Beta',
  authorizerSends: [],
  initiatorSends: [],
  existingLink: false,
  autoApprove: false,
  hintMismatch: false,
};

export interface Held {
  readonly path: string;
  readonly release: () => void;
  readonly fail: (code: string) => void;
}

/** An in-memory suite server. A request answers with the state it had when it arrived. */
export class FakeSuiteServer {
  public peers: readonly SuitePeer[] = [peer];
  public links: readonly SuiteLink[] = [link];
  public preview: AuthorizationPreview = preview;
  public readonly requests: string[] = [];
  public readonly held: Held[] = [];
  public holdNext = 0;
  public onRequest: (request: string) => void = () => undefined;
  readonly #failures = new Map<string, SuiteFlowError>();

  public failNext(request: string, code: string, details?: unknown): void {
    this.#failures.set(request, new SuiteFlowError(code, { details }));
  }

  public readonly request = async (method: string, path: string): Promise<unknown> => {
    const request = `${method} ${path.split('?')[0] ?? path}`;
    this.requests.push(request);
    this.onRequest(request);
    const failure = this.#failures.get(request);
    this.#failures.delete(request);
    const answer = failure === undefined ? this.#answer(request) : undefined;
    if (this.holdNext > 0) {
      this.holdNext -= 1;
      await new Promise<void>((resolve, reject) => {
        this.held.push({
          path: request,
          release: resolve,
          fail: (code) => {
            reject(new SuiteFlowError(code));
          },
        });
      });
    }
    if (failure !== undefined) throw failure;
    return answer;
  };

  #answer(request: string): unknown {
    switch (request) {
      case 'GET /suite/peers':
        return this.peers;
      case 'GET /suite/links':
        return this.links;
      case 'POST /suite/links':
        return { requestId: 'request', authorizeUrl: 'https://beta.example/suite/authorize' };
      case 'GET /suite/authorizations/preview':
        return this.preview;
      case 'POST /suite/authorizations':
        return { redirectUrl: 'https://beta.example/approved' };
      case 'POST /suite/authorizations/deny':
        return { redirectUrl: 'https://beta.example/denied' };
      case 'DELETE /suite/links/link':
        this.links = [];
        return undefined;
      case 'POST /suite/links/requests/request/complete':
        this.links = [link];
        return link;
      default:
        throw new SuiteFlowError('not_found');
    }
  }
}

export function memoryOAuthStorage(): OAuthSessionStorage & {
  readonly current: () => OAuthInFlightSession | null;
} {
  let stored: OAuthInFlightSession | null = null;
  return {
    current: () => stored,
    load: () => Promise.resolve(stored),
    save: (session) => {
      stored = session;
      return Promise.resolve();
    },
    clear: () => {
      stored = null;
      return Promise.resolve();
    },
  };
}

export function runtimeFixture(
  server: FakeSuiteServer,
  options: Partial<SuiteRuntimeOptions> = {},
): SuiteRuntime {
  let uuid = 0;
  return createSuiteRuntime({
    platform: 'web',
    origin: ORIGIN,
    transport: { accountBound: true, request: server.request },
    isCurrentIdentity: () => true,
    storage: memoryOAuthStorage(),
    randomUUID: () => {
      uuid += 1;
      return `uuid-${String(uuid)}`;
    },
    navigate: () => undefined,
    ...options,
  });
}

export async function settle(): Promise<void> {
  await new Promise<void>((resolve) => {
    setTimeout(resolve, 0);
  });
}

/** A request with the account whose token it carried. */
export function sentRequest(subject: string | null, method: string, path: string): string {
  return `${String(subject)} ${method} ${path.split('?')[0] ?? path}`;
}
