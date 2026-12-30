import { CodedError } from '@baukit/type-guards';
import { describe, expect, it } from 'vitest';

import {
  ApiUnavailableError,
  IDEMPOTENCY_KEY_HEADER,
  MockFetch,
  createApiFetch,
  requestsSent,
  type AccountBoundApiRuntimeOptions,
} from './index.js';

const KEYED_POST = { method: 'POST', body: '{}', headers: { [IDEMPOTENCY_KEY_HEADER]: 'key-1' } };

function device(options: Partial<AccountBoundApiRuntimeOptions> = {}) {
  const transport = new MockFetch();
  const fetch = createApiFetch({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    fetch: transport.fetch,
    sessionSubject: () => 'profile-a',
    retry: { sleep: () => Promise.resolve(), methods: ['GET', 'POST'], maxRetries: 1 },
    ...options,
  });
  const post = () => fetch('/items', KEYED_POST).catch((error: unknown) => error);
  return { post, transport };
}

const answer = (status: number, headers = {}) => new Response(null, { status, headers });

describe('requestsSent', () => {
  it('is 0 when the token could not be read, and the request is not sent', async () => {
    const { post, transport } = device({ tokenProvider: () => Promise.reject(new Error('503')) });

    expect(requestsSent(await post())).toBe(0);
    expect(transport.requests).toHaveLength(0);
  });

  it('is 0 for a call that a cooldown refuses', async () => {
    const { post, transport } = device({ retry: false });
    transport.enqueue(answer(503, { 'retry-after': '60' }));
    await post();

    const refused = await post();

    expect(refused).toBeInstanceOf(ApiUnavailableError);
    expect(requestsSent(refused)).toBe(0);
  });

  it('is 1 for one answer or one lost connection', async () => {
    const { post, transport } = device({ retry: false });
    transport.enqueue(answer(422)).enqueue(new TypeError('connection lost'));

    expect(requestsSent(await post())).toBe(1);
    expect(requestsSent(await post())).toBe(1);
  });

  it('counts the earlier try when the repeat is refused', async () => {
    const { post, transport } = device();
    transport.enqueue(answer(502)).enqueue(answer(409));

    const refused = await post();

    expect(refused).toMatchObject({ status: 409 });
    expect(requestsSent(refused)).toBe(2);
  });

  it('counts the try before a renewal that failed', async () => {
    const { post, transport } = device({
      tokenProvider: () => Promise.resolve('token'),
      onUnauthorized: () => Promise.reject(new Error('503')),
    });
    transport.enqueue(answer(502)).enqueue(answer(401));

    const failure = await post();

    expect(failure).toMatchObject({ message: 'API credentials could not be renewed' });
    expect(requestsSent(failure)).toBe(2);
  });

  it('keeps the higher count when two requests fail with one error', async () => {
    const shared = new CodedError('account_changed');
    let isChanged = false;
    const { post, transport } = device({
      retry: false,
      onUnauthorized: () => 'retry-once',
      tokenProvider: () => (isChanged ? Promise.reject(shared) : Promise.resolve('token')),
    });
    transport.enqueue(() => {
      isChanged = true;
      return answer(401);
    });
    const sent = await post();
    const unsent = await post();

    expect(transport.requests).toHaveLength(1);
    expect([sent, unsent]).toEqual([shared, shared]);
    expect(requestsSent(shared)).toBe(1);
  });

  it('is unknown for an error from somewhere else', () => {
    expect(requestsSent(new Error('body not readable'))).toBeUndefined();
    expect(requestsSent('text')).toBeUndefined();
  });
});
