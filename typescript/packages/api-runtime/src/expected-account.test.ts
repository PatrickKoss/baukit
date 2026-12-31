import createClient from 'openapi-fetch';
import { describe, expect, it } from 'vitest';

import {
  createApiFetch,
  MockFetch,
  requestsSent,
  type AccountBoundApiRuntimeOptions,
  type ExpectedAccount,
} from './index.js';
import { base64UrlJson } from './token-account.js';

const A: ExpectedAccount = { subject: 'profile-a', tokenSubject: 'sub-a' };
const COOKIE_A: ExpectedAccount = { subject: 'profile-a', tokenSubject: undefined };

const tokenOf = (sub: string) =>
  `${base64UrlJson({ alg: 'none' })}.${base64UrlJson({ iss: 'https://id.example.test', sub, iat: 1 })}.${'s'.repeat(16)}`;

function device(options: Partial<AccountBoundApiRuntimeOptions> = {}) {
  const session = { subject: 'profile-a' as string | undefined, token: tokenOf('sub-a') };
  const transport = new MockFetch();
  const fetch = createApiFetch({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    fetch: transport.fetch,
    retry: { sleep: () => Promise.resolve(), maxRetries: 1 },
    sessionSubject: () => session.subject,
    tokenProvider: () => Promise.resolve(session.token),
    ...options,
  });
  const send = (expectedAccount?: ExpectedAccount) =>
    fetch('/items', expectedAccount === undefined ? {} : { expectedAccount }).catch(
      (error: unknown) => error,
    );
  return { fetch, send, session, transport };
}

const changed = { code: 'account_changed' };

describe('a request for an expected account', () => {
  it('goes out when the session and the token belong to it', async () => {
    const { send, transport } = device();
    transport.enqueueJson({});

    await expect(send(A)).resolves.toHaveProperty('status', 200);
  });

  it.each([
    ['the session already says A and the token belongs to B', 'profile-a', 'sub-b'],
    ['the session still says B and the token belongs to A', 'profile-b', 'sub-a'],
    ['both belong to B', 'profile-b', 'sub-b'],
    ['nobody is confirmed', undefined, 'sub-a'],
  ])('is not sent when %s', async (_case, subject, sub) => {
    const { send, session, transport } = device();
    Object.assign(session, { subject, token: tokenOf(sub) });

    const failure = await send(A);

    expect(failure).toMatchObject(changed);
    expect(requestsSent(failure)).toBe(0);
    expect(transport.requests).toHaveLength(0);
  });

  it('is not sent with a token that names nobody', async () => {
    const { send, session, transport } = device();
    session.token = 'opaque';

    await expect(send(A)).resolves.toMatchObject(changed);
    expect(transport.requests).toHaveLength(0);
    transport.enqueueJson({});
    await expect(send(COOKIE_A)).resolves.toHaveProperty('status', 200);
  });

  it('is not sent when the account changes while the token is read', async () => {
    const { send, session, transport } = device({
      tokenProvider: () => {
        session.subject = undefined;
        return Promise.resolve(tokenOf('sub-a'));
      },
    });

    await expect(send(A)).resolves.toMatchObject(changed);
    expect(transport.requests).toHaveLength(0);
  });

  it('is not repeated after a 502 when the session ended meanwhile', async () => {
    const { send, session, transport } = device();
    transport.enqueue(() => {
      session.subject = undefined;
      return new Response(null, { status: 502 });
    });

    const failure = await send(A);

    expect(failure).toMatchObject(changed);
    expect(requestsSent(failure)).toBe(1);
  });

  it('is not sent by a runtime that knows no session', async () => {
    const transport = new MockFetch();
    const fetch = createApiFetch({
      baseUrl: 'https://api.example.test',
      environment: 'test',
      fetch: transport.fetch,
    });

    await expect(fetch('/items', { expectedAccount: COOKIE_A })).rejects.toMatchObject(changed);
  });

  it('is checked for a generated client too', async () => {
    const { fetch, session, transport } = device();
    const client = createClient<{
      '/items': { get: { responses: { 200: { content: { 'application/json': object } } } } };
    }>({ baseUrl: 'https://api.example.test', fetch });
    session.token = tokenOf('sub-b');

    await expect(client.GET('/items', { expectedAccount: A })).rejects.toMatchObject(changed);
    expect(transport.requests).toHaveLength(0);
  });
});
