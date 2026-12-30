import { IDEMPOTENCY_KEY_HEADER } from '@baukit/api-runtime';
import { IDEMPOTENCY_KEY_EXPIRED_CODE } from '@baukit/api-runtime/idempotency';
import { isRecord, isString } from '@baukit/type-guards';

import type { AppliedAnswer } from './contracts.js';

const HOUR_MS = 3_600_000;
export const DAY_MS = 24 * HOUR_MS;

/** While a receipt has its answer, a repeat gets it again. */
export const RECEIPT_EXPIRES_MS = 24 * HOUR_MS;
/** After this the server does the effect of an old key once more. */
export const RECEIPT_FORGOTTEN_MS = 30 * DAY_MS;

export interface ServerPost {
  readonly key: string;
  readonly id: string;
  readonly text: string;
  readonly tokenSubject: string;
}

/** Decides one POST. `commit` handles it as a correct server does. */
export type PostHandler = (
  commit: () => Response,
  post: ServerPost,
) => Response | Promise<Response>;

export function errorAnswer(
  status: number,
  code: string,
  headers: Record<string, string> = {},
): Response {
  const body = { error: { code, message: code, requestId: 'request', details: {} } };
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json', ...headers },
  });
}

/** A server that counts effects. It does not deduplicate by ID, so a second effect shows. */
export class ConformanceServer {
  now = Date.UTC(2026, 0, 1);
  /** Everything that arrived, in order. */
  readonly posts: ServerPost[] = [];
  /** The IDs of the requests that had an effect, in order. */
  readonly effects: string[] = [];
  /** How often the queue asked `isApplied`. */
  questions = 0;
  /** Overrides the true answer to `isApplied`. */
  answer: AppliedAnswer | undefined;
  /** Whether a known ID gets success without a second effect, whatever its key. */
  recognisesIds = false;
  private readonly handlers: PostHandler[] = [];
  private readonly receipts = new Map<string, number>();

  /** The next POST goes to `handler`, the one after it to the next handler. */
  next(...handlers: PostHandler[]): void {
    this.handlers.push(...handlers);
  }

  /** Forgets the handlers that no POST reached. */
  replaceNext(handlers: readonly PostHandler[]): void {
    this.handlers.splice(0, this.handlers.length, ...handlers);
  }

  readonly fetch = async (input: RequestInfo | URL): Promise<Response> => {
    const request = new Request(input);
    if (request.signal.aborted) throw new TypeError('aborted');
    if (request.method === 'GET') return this.question(new URL(request.url));
    const post = await readPost(request);
    this.posts.push(post);
    const handler = this.handlers.shift() ?? ((commit) => commit());
    return handler(() => this.commit(post), post);
  };

  private question(url: URL): Response {
    this.questions += 1;
    const id = url.pathname.split('/').at(-1) ?? '';
    const truth = this.effects.includes(id) ? 'applied' : 'not-applied';
    return Response.json({ answer: this.answer ?? truth });
  }

  private commit({ key, id, tokenSubject }: ServerPost): Response {
    if (this.recognisesIds && this.effects.includes(id)) return Response.json({ id });
    const receipt = `${tokenSubject}/${key}`;
    const committedAt = this.receipts.get(receipt);
    const age = committedAt === undefined ? Infinity : this.now - committedAt;
    if (age >= RECEIPT_FORGOTTEN_MS) {
      this.receipts.set(receipt, this.now);
      this.effects.push(id);
    } else if (age >= RECEIPT_EXPIRES_MS) {
      return errorAnswer(409, IDEMPOTENCY_KEY_EXPIRED_CODE);
    }
    return Response.json({ id });
  }
}

async function readPost(request: Request): Promise<ServerPost> {
  const body: unknown = await request.json();
  if (!isRecord(body) || !isString(body['id']) || !isString(body['text'])) {
    throw new Error('The queue sent a body that nobody added.');
  }
  return {
    id: body['id'],
    text: body['text'],
    key: request.headers.get(IDEMPOTENCY_KEY_HEADER) ?? '',
    tokenSubject: readTokenSubject(request),
  };
}

const SIGNATURE = 'x'.repeat(43);

/** A token with `sub`, `iss` and `iat`, as the API runtime reads them. */
export function conformanceToken(sub: string): string {
  const parts = [{ alg: 'none' }, { iss: 'https://id.example.test', sub, iat: 1 }];
  return [...parts.map((part) => btoa(JSON.stringify(part)).replace(/=+$/u, '')), SIGNATURE].join(
    '.',
  );
}

function readTokenSubject(request: Request): string {
  const payload = request.headers.get('authorization')?.split('.')[1] ?? btoa('{}');
  const claims: unknown = JSON.parse(atob(payload));
  return isRecord(claims) && isString(claims['sub']) ? claims['sub'] : 'nobody';
}
