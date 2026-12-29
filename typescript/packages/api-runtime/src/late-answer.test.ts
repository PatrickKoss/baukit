import { describe, expect, it } from 'vitest';

import { createProfileErasureClient } from './erasure.js';
import { createApiFetch, MockFetch, type ApiRuntimeOptions } from './index.js';

const operationId = 'bd6f2039-9143-44c4-b41a-43aa5626b7b2';
const accountChanged = expect.objectContaining({ code: 'account_changed' }) as Error;
const ENVELOPE = {
  error: { code: 'not_found', message: 'gone', requestId: 'request', details: {} },
};

/** One device whose account changes when the test says so. */
function device(options: Partial<ApiRuntimeOptions> = {}) {
  let subject: string | undefined = 'account-a';
  const transport = new MockFetch();
  const show = (next: string | undefined) => {
    subject = next;
  };
  const fetch = createApiFetch({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    fetch: transport.fetch,
    sessionSubject: () => subject,
    ...options,
  });
  const answerAfter = (next: string | undefined, response: Response) =>
    transport.enqueue(() => {
      show(next);
      return response;
    });
  return { fetch, show, transport, answerAfter };
}

describe('the answer to the request that ends the account', () => {
  it.each([
    [200, { status: 'completed', operationId, completedAt: '2026-10-03T12:00:00Z' }],
    [202, { status: 'pending', operationId }],
  ])(
    'reaches the deletion with status %i when the session is over by then',
    async (status, body) => {
      const { fetch, answerAfter } = device();
      answerAfter(undefined, Response.json(body, { status }));
      const stored = new Map<string, { key: string; createdAtMs: number }>();
      const client = createProfileErasureClient({
        fetch,
        account: 'account-a',
        storage: {
          get: (slot) => Promise.resolve(stored.get(slot) ?? null),
          set: (slot, value) => Promise.resolve(void stored.set(slot, value)),
          delete: (slot) => Promise.resolve(void stored.delete(slot)),
        },
      });

      await expect(client.erase()).resolves.toEqual(body);
    },
  );

  it('reaches the sign-out, whose body is read after the session ended', async () => {
    const { fetch, show, transport } = device();
    transport.enqueue(Response.json({ signedOut: true }));

    const response = await fetch('/session', { method: 'DELETE' });
    show(undefined);

    await expect(response.json()).resolves.toEqual({ signedOut: true });
  });

  it('reaches a runtime without a session subject whoever is signed in by then', async () => {
    const transport = new MockFetch().enqueue(Response.json({ id: 1 }));
    const fetch = createApiFetch({
      baseUrl: 'https://api.example.test',
      environment: 'test',
      fetch: transport.fetch,
    });

    await expect((await fetch('/me')).json()).resolves.toEqual({ id: 1 });
  });
});

describe('an answer that arrives after another account signed in', () => {
  it('does not reach the caller when the request succeeded', async () => {
    const { fetch, answerAfter } = device();
    answerAfter('account-b', Response.json({ text: 'of account a' }));

    await expect(fetch('/items')).rejects.toEqual(accountChanged);
  });

  it.each([404, 500])('names the account change and not the error for a %i', async (status) => {
    const { fetch, answerAfter } = device({ retry: false });
    answerAfter('account-b', Response.json(ENVELOPE, { status }));

    const error: unknown = await fetch('/items').catch((cause: unknown) => cause);

    expect(error).toEqual(accountChanged);
    expect(error).toHaveProperty('cause', expect.objectContaining({ code: 'not_found', status }));
  });

  it('reaches the caller when the request went to another service', async () => {
    const { fetch, answerAfter } = device();
    answerAfter('account-b', Response.json({ file: 1 }));

    const response = await fetch('https://files.example.test/a');

    await expect(response.json()).resolves.toEqual({ file: 1 });
  });
});

describe('a body that is read after another account signed in', () => {
  it.each(['arrayBuffer', 'blob', 'json', 'text'] as const)(
    'is refused by %s()',
    async (reader) => {
      const { fetch, show, transport } = device();
      transport.enqueue(Response.json({ text: 'of account a' }));

      const response = await fetch('/items');
      show('account-b');

      await expect(response[reader]()).rejects.toEqual(accountChanged);
    },
  );

  it('is refused when the account changes while the body arrives', async () => {
    const { fetch, show, transport } = device();
    let send = (): void => undefined;
    const body = new ReadableStream<Uint8Array>({
      start(controller) {
        send = () => {
          controller.enqueue(new TextEncoder().encode('{"text":"of account a"}'));
          controller.close();
        };
      },
    });
    transport.enqueue(new Response(body));

    const reading = (await fetch('/items')).json();
    show('account-b');
    send();

    await expect(reading).rejects.toEqual(accountChanged);
  });

  it('is refused by a clone', async () => {
    const { fetch, show, transport } = device();
    transport.enqueue(Response.json({ text: 'of account a' }));

    const copy = (await fetch('/items')).clone();
    show('account-b');

    await expect(copy.json()).rejects.toEqual(accountChanged);
  });

  it('stays readable while the account is signed in', async () => {
    const { fetch, transport } = device();
    transport.enqueue(Response.json({ id: 1 }, { status: 201 }));

    const response = await fetch('/items');

    expect(response.status).toBe(201);
    await expect(response.clone().text()).resolves.toBe('{"id":1}');
    await expect(response.json()).resolves.toEqual({ id: 1 });
    expect(response.bodyUsed).toBe(true);
  });
});
