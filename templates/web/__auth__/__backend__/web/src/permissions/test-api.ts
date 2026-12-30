import {
  createApiFetch,
  type AccountBoundFetch,
  type FetchImplementation,
} from '@baukit/api-runtime';

import type { paths } from '../../../generated/openapi';

const HTTP_OK = 200;
const HTTP_CREATED = 201;
const HTTP_NO_CONTENT = 204;

type Method = 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE';
type PathKey = keyof paths;
type Operation<M extends Method, P extends PathKey> =
  Lowercase<M> extends keyof paths[P] ? NonNullable<paths[P][Lowercase<M>]> : never;
type ConcretePath<P extends string> = P extends `${infer Head}{${string}}${infer Tail}`
  ? `${Head}${string}${ConcretePath<Tail>}`
  : P;
type CallPattern<M extends Method, P extends PathKey> = [Operation<M, P>] extends [never]
  ? never
  : `${M} ${ConcretePath<P>}`;

export type ApiCall = {
  [P in PathKey]: { [M in Method]: CallPattern<M, P> }[Method];
}[PathKey];

type JsonBody<Response> = Response extends { content: { 'application/json': infer Body } }
  ? Body
  : never;
type SuccessStatus<Responses> = Extract<keyof Responses, 200 | 201 | 202 | 204>;
type SuccessResponse<Responses, S extends SuccessStatus<Responses>> = S extends keyof Responses
  ? [JsonBody<Responses[S]>] extends [never]
    ? {
        readonly status: S;
        readonly body?: undefined;
        readonly bodyFor?: undefined;
        readonly headers?: Readonly<Record<string, string>>;
      }
    : | {
          readonly status: S;
          readonly body: JsonBody<Responses[S]>;
          readonly bodyFor?: undefined;
          readonly headers?: Readonly<Record<string, string>>;
        }
      | {
          readonly status: S;
          readonly body?: undefined;
          readonly bodyFor: (query: URLSearchParams) => JsonBody<Responses[S]>;
          readonly headers?: Readonly<Record<string, string>>;
        }
  : never;
type SuccessAnswer<M extends Method, P extends PathKey> =
  Operation<M, P> extends { responses: infer Responses }
    ? SuccessStatus<Responses> extends infer S
      ? S extends SuccessStatus<Responses>
        ? SuccessResponse<Responses, S>
        : never
      : never
    : never;
type MatchingAnswer<Call extends string> = {
  [P in PathKey]: {
    [M in Method]: Call extends CallPattern<M, P> ? SuccessAnswer<M, P> : never;
  }[Method];
}[PathKey];

export interface RefusalAnswer {
  readonly kind: 'refusal';
  readonly status: number;
  readonly body: {
    readonly error: {
      readonly code: string;
      readonly message: string;
      readonly requestId: string;
      readonly details: Readonly<Record<string, unknown>>;
    };
  };
  readonly bodyFor?: undefined;
  readonly headers?: Readonly<Record<string, string>>;
}

export interface UnreadableAnswer {
  readonly kind: 'unreadable';
  readonly status: number;
  readonly body?: unknown;
  readonly bodyFor?: (query: URLSearchParams) => unknown;
  readonly headers?: Readonly<Record<string, string>>;
}

export type ApiAnswer<Call extends ApiCall> =
  MatchingAnswer<Call> | RefusalAnswer | UnreadableAnswer;

interface StoredAnswer {
  readonly status: number;
  readonly body?: unknown;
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
  askFirst: [] as string[],
  createdAt: '2026-12-01T10:00:00Z',
  expiresAt: '2100-01-01T10:00:00Z',
  active: true,
};

export const AGENT = {
  id: 'grant-1',
  clientId: 'https://assistant.example/client.json',
  label: 'HELPER',
  permissions: ['items:read', 'old-reports:read'],
  askFirst: [] as string[],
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
  state: 'pending' as const,
  createdAt: '2026-12-20T10:00:00Z',
  expiresAt: '2100-01-01T10:00:00Z',
  target: { id: 'item-1', name: 'BOOK' },
};

export const refusal = (
  status: number,
  code: string,
  details: Record<string, unknown> = {},
): RefusalAnswer => ({
  kind: 'refusal',
  status,
  body: { error: { code, message: 'server detail', requestId: 'request-1', details } },
});

export const unreadable = (status: number, body: unknown): UnreadableAnswer => ({
  kind: 'unreadable',
  status,
  body,
});

function entry<Call extends ApiCall>(call: Call, answer: ApiAnswer<Call>): [string, StoredAnswer] {
  return [call, answer];
}

function normalAnswers(): Map<string, StoredAnswer> {
  return new Map<string, StoredAnswer>([
    entry('GET /permissions', { status: HTTP_OK, body: { version: 1, permissions: PERMISSIONS } }),
    entry('GET /api-tokens', { status: HTTP_OK, body: [TOKEN] }),
    entry('GET /agent-grants', { status: HTTP_OK, body: [AGENT, REVOKED_AGENT] }),
    entry('GET /pending-actions', { status: HTTP_OK, body: [] }),
    entry('POST /api-tokens', { status: HTTP_CREATED, body: { ...TOKEN, token: SECRET } }),
    entry('DELETE /api-tokens/token-1', { status: HTTP_NO_CONTENT }),
    entry('PATCH /agent-grants/grant-1', { status: HTTP_OK, body: AGENT }),
    entry('DELETE /agent-grants/grant-1', { status: HTTP_NO_CONTENT }),
    entry('POST /agent-grants/grant-2/reconnect', {
      status: HTTP_OK,
      body: { ...AGENT, id: 'grant-3', label: 'FORMER' },
    }),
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

  set<Call extends ApiCall>(call: Call, answer: ApiAnswer<Call>): void {
    this.#answers.set(call, answer);
  }

  /** Sets an answer for a route that is not in `generated/openapi.d.ts`. */
  setUnlisted(call: string, answer: StoredAnswer): void {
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
