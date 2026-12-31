import {
  createApiFetch,
  type AccountBoundFetch,
  type FetchImplementation,
} from '@baukit/api-runtime';

const HTTP_OK = 200;
const HTTP_CREATED = 201;
const HTTP_NO_CONTENT = 204;

interface FakeAnswer {
  readonly status: number;
  readonly body?: unknown;
  /** Instead of `body`, when the answer depends on the query. */
  readonly bodyFor?: (query: URLSearchParams) => unknown;
  readonly headers?: Readonly<Record<string, string>>;
}

export interface FakeRequest {
  readonly call: string;
  readonly query: URLSearchParams;
  readonly body: unknown;
}

export const SECRET = 'pat_test-secret-that-shows-once';

export const PERMISSIONS = [
  { scope: 'items:read', action: 'read', onByDefault: true },
  { scope: 'items:write', action: 'write', onByDefault: false },
  { scope: 'items:delete', action: 'delete', onByDefault: false },
];

export const TOKEN = {
  id: 'token-1',
  name: 'BACKUP',
  displayPrefix: 'pat_4fQ2',
  permissions: ['items:read'],
  createdAt: '2026-12-01T10:00:00Z',
  expiresAt: '2100-01-01T10:00:00Z',
  active: true,
};

export const AGENT = {
  id: 'grant-1',
  clientId: 'https://assistant.example/client.json',
  label: 'HELPER',
  permissions: ['items:read', 'old-reports:read'],
  createdAt: '2026-12-01T10:00:00Z',
  expiresAt: '2100-01-01T10:00:00.123456Z',
  active: true,
};

export const REVOKED_AGENT = {
  ...AGENT,
  id: 'grant-2',
  label: 'FORMER',
  revokedAt: '2026-12-10T10:00:00Z',
  active: false,
};

export const QUESTION = {
  id: 'action-1',
  kind: 'item.delete',
  permissions: ['items:delete'],
  via: 'oauth_client',
  viaId: 'grant-1',
  state: 'pending',
  createdAt: '2026-12-20T10:00:00Z',
  expiresAt: '2100-01-01T10:00:00Z',
  target: { id: 'item-1', name: 'BOOK' },
};

export const refusal = (
  status: number,
  code: string,
  details: Record<string, unknown> = {},
): FakeAnswer => ({
  status,
  body: { error: { code, message: 'server detail', requestId: 'request-1', details } },
});

function normalAnswers(): Map<string, FakeAnswer> {
  return new Map<string, FakeAnswer>([
    ['GET /permissions', { status: HTTP_OK, body: { version: 1, permissions: PERMISSIONS } }],
    ['GET /api-tokens', { status: HTTP_OK, body: [TOKEN] }],
    ['GET /agent-grants', { status: HTTP_OK, body: [AGENT, REVOKED_AGENT] }],
    ['GET /pending-actions', { status: HTTP_OK, body: [] }],
    ['POST /api-tokens', { status: HTTP_CREATED, body: { ...TOKEN, token: SECRET } }],
    ['DELETE /api-tokens/token-1', { status: HTTP_NO_CONTENT }],
    ['PATCH /agent-grants/grant-1', { status: HTTP_OK, body: AGENT }],
    ['DELETE /agent-grants/grant-1', { status: HTTP_NO_CONTENT }],
    [
      'POST /agent-grants/grant-2/reconnect',
      { status: HTTP_OK, body: { ...AGENT, id: 'grant-3', label: 'FORMER' } },
    ],
  ]);
}

/** Stands in for the API of the signed-in account in tests. `set` changes one answer. */
export class FakeApi {
  readonly #answers = normalAnswers();
  readonly #held = new Map<string, Promise<void>>();
  readonly requests: FakeRequest[] = [];

  readonly fetch: AccountBoundFetch = Object.assign(
    createApiFetch({
      baseUrl: 'https://api.example.test',
      environment: 'test',
      retry: false,
      fetch: (input, init) => this.#answer(input, init),
    }),
    { accountBound: true as const },
  );

  set(call: string, answer: FakeAnswer): void {
    this.#answers.set(call, answer);
  }

  /** Keeps the call open until the returned function runs. */
  hold(call: string): () => void {
    let release = (): void => undefined;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    this.#held.set(call, held);
    return release;
  }

  sent(call: string): readonly FakeRequest[] {
    return this.requests.filter((request) => request.call === call);
  }

  async #answer(...[input, init]: Parameters<FetchImplementation>): Promise<Response> {
    const request = new Request(input, init);
    const { pathname, searchParams } = new URL(request.url);
    const call = `${request.method} ${pathname}`;
    const text = await request.text();
    this.requests.push({
      call,
      query: searchParams,
      body: text === '' ? undefined : JSON.parse(text),
    });
    const answer = this.#answers.get(call);
    await this.#held.get(call);
    if (answer === undefined) throw new TypeError(`${call} has no answer.`);
    const { status, headers = {}, body = answer.bodyFor?.(searchParams) } = answer;
    return body === undefined
      ? new Response(null, { status, headers })
      : Response.json(body, { status, headers });
  }
}
