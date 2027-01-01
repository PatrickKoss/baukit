import {
  commitCursorAfterLocalTransaction,
  parseRetryAfter,
  SyncTransport,
  type SyncRequestInit,
  validatePullPage,
  validatePushOutcomeCoverage,
} from '@baukit/sync-client';

class ProductApiClient {
  request<T>(_path: string, _init: RequestInit = {}): Promise<T> {
    return Promise.reject(new Error('compile-only request'));
  }
}

/** A product client that returns the parsed body without naming its type. */
function parsedRequest(_path: string, init?: SyncRequestInit): Promise<unknown> {
  const parsed: unknown = JSON.parse(init?.body ?? 'null');
  return Promise.resolve(parsed);
}

const apiClient = new ProductApiClient();
const transport = new SyncTransport({ request: apiClient.request.bind(apiClient) });
const parsedTransport = new SyncTransport({ request: parsedRequest });
const response = transport.request('/sync/push') satisfies Promise<unknown>;
const retryAt = parseRetryAfter('5') satisfies string;
const page = validatePullPage(1, { nextCursor: 2, hasMore: false }, (left, right) => left - right);
const outcomes = validatePushOutcomeCoverage(
  [{ key: 'one' }],
  [{ key: 'one', result: 'accepted' }],
  { submittedKey: (item) => item.key, outcomeKey: (item) => item.key },
);
const committed: Promise<string> = commitCursorAfterLocalTransaction({
  nextCursor: 2,
  transaction: () => Promise.resolve('applied'),
  commitCursor: () => undefined,
});

export { committed, outcomes, page, parsedTransport, response, retryAt, transport };
