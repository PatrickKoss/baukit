import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import {
  ApiError,
  ApiUnavailableError,
  HttpError,
  IDEMPOTENCY_KEY_HEADER,
  MockFetch,
  NetworkError,
  createApiFetch,
  isApiUnavailableError,
  type FetchImplementation,
} from './index.js';

const baseOptions = { baseUrl: 'https://api.example.test/v1', environment: 'test' } as const;
const START = Date.UTC(2026, 0, 1);

function manualClock(): { now: () => number; advance: (ms: number) => void } {
  let current = START;
  return {
    now: () => current,
    advance: (ms) => {
      current += ms;
    },
  };
}

function clockedRetry(clock: ReturnType<typeof manualClock>, delays: number[]) {
  return {
    random: () => 1,
    sleep: (delayMs: number) => {
      delays.push(delayMs);
      clock.advance(delayMs);
      return Promise.resolve();
    },
  };
}

function refusal(status: number, headers: Record<string, string>): Response {
  const error = { code: 'refused', message: 'Refused.', requestId: 'request-1', details: {} };
  return Response.json({ error }, { status, headers });
}

function hangingFetch(): FetchImplementation {
  return (_input, init) =>
    new Promise((_resolve, reject) => {
      init?.signal?.addEventListener('abort', () => {
        reject(new DOMException('aborted', 'AbortError'));
      });
    });
}

afterEach(() => {
  vi.useRealTimers();
});

describe('request timeout', () => {
  function streamingFetch(seen: AbortSignal[]): FetchImplementation {
    return (_input, init) => {
      const signal = init?.signal;
      if (signal) seen.push(signal);
      const body = new ReadableStream<Uint8Array>({
        start(controller) {
          controller.enqueue(new TextEncoder().encode('data: 1\n\n'));
          signal?.addEventListener('abort', () => {
            controller.error(new DOMException('aborted', 'AbortError'));
          });
        },
      });
      return Promise.resolve(
        new Response(body, { headers: { 'content-type': 'text/event-stream' } }),
      );
    };
  }

  it('forwards a caller abort to the transport while the body streams', async () => {
    const seen: AbortSignal[] = [];
    const caller = new AbortController();
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: streamingFetch(seen),
      requestTimeoutMs: 1_000,
    });

    const response = await apiFetch('/events', { signal: caller.signal });
    const reader = response.body?.getReader();
    await reader?.read();
    caller.abort();

    expect(seen[0]?.aborted).toBe(true);
    await expect(reader?.read()).rejects.toThrow('aborted');
    expect(response.status).toBe(200);
    expect(response).toBeInstanceOf(Response);
  });

  it("returns the transport's own Response", async () => {
    const transportResponse = new Response('{"id":1}', {
      headers: { 'content-type': 'application/json' },
    });
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: () => Promise.resolve(transportResponse),
      requestTimeoutMs: 1_000,
      retry: false,
    });

    const response = await apiFetch('/items/1');

    expect(response).toBe(transportResponse);
    await expect(response.json()).resolves.toEqual({ id: 1 });
  });

  it('stops the timeout once the headers arrive', async () => {
    vi.useFakeTimers();
    const seen: AbortSignal[] = [];
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: streamingFetch(seen),
      requestTimeoutMs: 1_000,
    });

    await apiFetch('/events');
    await vi.advanceTimersByTimeAsync(5_000);

    expect(seen[0]?.aborted).toBe(false);
  });

  it.each([204, 205, 304])(
    'returns a %i response as is even when the transport gives it an empty body stream',
    async (status) => {
      const transportResponse = new Response(new ReadableStream<Uint8Array>());
      Object.defineProperty(transportResponse, 'status', { value: status });
      const apiFetch = createApiFetch({
        ...baseOptions,
        fetch: () => Promise.resolve(transportResponse),
        requestTimeoutMs: 1_000,
        retry: false,
      });

      const response = await apiFetch('/items/1', { method: 'DELETE' });

      expect(response).toBe(transportResponse);
    },
  );

  it('returns the transport response as is when the global Response cannot hold a stream body', async () => {
    const transportResponse = new Response(
      new ReadableStream<Uint8Array>({
        start(controller) {
          controller.enqueue(new TextEncoder().encode('{"id":1}'));
          controller.close();
        },
      }),
    );
    class StreamlessResponse {
      readonly body = undefined;
    }
    vi.stubGlobal('Response', StreamlessResponse);
    try {
      const apiFetch = createApiFetch({
        ...baseOptions,
        fetch: () => Promise.resolve(transportResponse),
        requestTimeoutMs: 1_000,
        retry: false,
      });

      const response = await apiFetch('/items/1');

      expect(response).toBe(transportResponse);
      await expect(response.json()).resolves.toEqual({ id: 1 });
    } finally {
      vi.unstubAllGlobals();
    }
  });

  describe('without AbortSignal.any', () => {
    let anyDescriptor: PropertyDescriptor | undefined;

    beforeEach(() => {
      anyDescriptor = Object.getOwnPropertyDescriptor(AbortSignal, 'any');
      Reflect.deleteProperty(AbortSignal, 'any');
    });

    afterEach(() => {
      if (anyDescriptor) Object.defineProperty(AbortSignal, 'any', anyDescriptor);
    });

    it('forwards a caller abort before the headers', async () => {
      const caller = new AbortController();
      const apiFetch = createApiFetch({
        ...baseOptions,
        fetch: hangingFetch(),
        requestTimeoutMs: 1_000,
        retry: false,
      });

      const pending = apiFetch('/hang', { signal: caller.signal }).catch((error: unknown) => error);
      caller.abort();

      expect('any' in AbortSignal).toBe(false);
      await expect(pending).resolves.toMatchObject({ aborted: true });
    });

    it('disposes the caller link at the headers', async () => {
      const seen: AbortSignal[] = [];
      const caller = new AbortController();
      const apiFetch = createApiFetch({
        ...baseOptions,
        fetch: streamingFetch(seen),
        requestTimeoutMs: 1_000,
      });

      await apiFetch('/events', { signal: caller.signal });
      caller.abort();

      expect('any' in AbortSignal).toBe(false);
      expect(seen[0]?.aborted).toBe(false);
    });
  });

  it('fails a hanging attempt after requestTimeoutMs as a non-aborted network error', async () => {
    vi.useFakeTimers();
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: hangingFetch(),
      requestTimeoutMs: 1_000,
      retry: false,
    });

    const pending = apiFetch('/hang').catch((error: unknown) => error);
    await vi.advanceTimersByTimeAsync(1_000);
    const caught = await pending;

    expect(caught).toBeInstanceOf(NetworkError);
    expect(caught).toMatchObject({ aborted: false, message: 'API request timed out' });
  });

  it('defaults to a 30 second timeout', async () => {
    vi.useFakeTimers();
    const apiFetch = createApiFetch({ ...baseOptions, fetch: hangingFetch(), retry: false });
    let settled = false;
    const pending = apiFetch('/hang').catch((error: unknown) => {
      settled = true;
      return error;
    });

    await vi.advanceTimersByTimeAsync(29_999);
    expect(settled).toBe(false);
    await vi.advanceTimersByTimeAsync(1);
    await expect(pending).resolves.toMatchObject({ message: 'API request timed out' });
  });

  it('still honours the caller signal and reports it as aborted', async () => {
    const controller = new AbortController();
    const apiFetch = createApiFetch({ ...baseOptions, fetch: hangingFetch(), retry: false });
    const pending = apiFetch('/hang', { signal: controller.signal }).catch(
      (error: unknown) => error,
    );
    controller.abort('stop');

    await expect(pending).resolves.toMatchObject({ aborted: true });
  });

  it('retries a timed-out GET', async () => {
    vi.useFakeTimers();
    let calls = 0;
    const fetch: FetchImplementation = (input, init) => {
      calls += 1;
      return calls === 1 ? hangingFetch()(input, init) : Promise.resolve(new Response('{}'));
    };
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch,
      requestTimeoutMs: 100,
      retry: { baseDelayMs: 0 },
    });

    const pending = apiFetch('/slow');
    await vi.advanceTimersByTimeAsync(101);
    await expect(pending).resolves.toHaveProperty('status', 200);
    expect(calls).toBe(2);
  });
});

describe('Retry-After', () => {
  it.each([429, 503])('retries a GET %i after the delay-seconds value', async (status) => {
    const clock = manualClock();
    const delays: number[] = [];
    const mock = new MockFetch()
      .enqueue(new Response(null, { status, headers: { 'retry-after': '3' } }))
      .enqueueJson({ ok: true });
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      now: clock.now,
      retry: clockedRetry(clock, delays),
    });

    await expect(apiFetch('/limited')).resolves.toHaveProperty('status', 200);
    expect(delays).toEqual([3_000]);
  });

  it('accepts an HTTP date and holds the route for a wait above maxRetryAfterMs', async () => {
    const clock = manualClock();
    const delays: number[] = [];
    const inTwoSeconds = new Date(START + 2_000).toUTCString();
    const inAnHour = new Date(START + 3_600_000).toUTCString();
    const mock = new MockFetch()
      .enqueue(new Response(null, { status: 503, headers: { 'retry-after': inTwoSeconds } }))
      .enqueue(new Response(null, { status: 429, headers: { 'retry-after': inAnHour } }));
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      now: clock.now,
      retry: { ...clockedRetry(clock, delays), maxRetryAfterMs: 10_000 },
    });

    await expect(apiFetch('/limited')).rejects.toMatchObject({ status: 429 });
    await expect(apiFetch('/limited')).rejects.toMatchObject({ retryAt: START + 3_600_000 });
    expect(delays).toEqual([2_000]);
  });

  it.each([
    { header: '3600', retryAfterMs: 3_600_000 },
    { header: new Date(START + 90_000).toUTCString(), retryAfterMs: 90_000 },
    { header: '0', retryAfterMs: 0 },
  ])(
    'gives the caller the whole wait of Retry-After: $header',
    async ({ header, retryAfterMs }) => {
      const mock = new MockFetch().enqueue(refusal(429, { 'retry-after': header }));
      const apiFetch = createApiFetch({
        ...baseOptions,
        fetch: mock.fetch,
        now: manualClock().now,
        retry: { maxRetries: 0, maxRetryAfterMs: 1_000 },
      });

      const caught = await apiFetch('/limited').catch((error: unknown) => error);
      expect(caught).toBeInstanceOf(ApiError);
      expect(caught).toMatchObject({ status: 429, retryAfterMs });
    },
  );

  it.each([
    { what: 'no header', status: 429, headers: {} },
    { what: 'an unreadable header', status: 503, headers: { 'retry-after': 'soon' } },
    { what: 'a status without a wait', status: 409, headers: { 'retry-after': '5' } },
  ])('names no wait for $what', async ({ status, headers }) => {
    const mock = new MockFetch().enqueue(refusal(status, headers));
    const apiFetch = createApiFetch({ ...baseOptions, fetch: mock.fetch, retry: false });

    const caught = await apiFetch('/limited').catch((error: unknown) => error);
    expect(caught).toBeInstanceOf(ApiError);
    expect(caught).not.toHaveProperty('retryAfterMs');
  });

  it.each([
    { what: 'the whole wait', headers: { 'retry-after': '3600' }, retryAfterMs: 3_600_000 },
    { what: 'no wait without the header', headers: {}, retryAfterMs: undefined },
  ])('names $what of an answer without an envelope', async ({ headers, retryAfterMs }) => {
    const mock = new MockFetch().enqueue(new Response('busy', { status: 503, headers }));
    const apiFetch = createApiFetch({ ...baseOptions, fetch: mock.fetch, retry: false });

    const caught = await apiFetch('/limited').catch((error: unknown) => error);
    expect(caught).toBeInstanceOf(HttpError);
    expect((caught as HttpError).retryAfterMs).toBe(retryAfterMs);
  });

  it('does not retry an unkeyed POST but still starts the route cooldown', async () => {
    const clock = manualClock();
    const mock = new MockFetch().enqueue(
      new Response(null, { status: 429, headers: { 'retry-after': '5' } }),
    );
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      now: clock.now,
      retry: { methods: ['GET', 'POST'] },
    });

    await expect(apiFetch('/write', { method: 'POST' })).rejects.toBeInstanceOf(HttpError);
    const caught = await apiFetch('/write', { method: 'POST' }).catch((error: unknown) => error);
    expect(caught).toBeInstanceOf(ApiUnavailableError);
    expect(caught).toMatchObject({ retryAt: START + 5_000 });
    expect(mock.requests).toHaveLength(1);
  });

  it('retries a keyed POST that opted in', async () => {
    const clock = manualClock();
    const mock = new MockFetch()
      .enqueue(new Response(null, { status: 429, headers: { 'retry-after': '1' } }))
      .enqueueJson({}, { status: 201 });
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      now: clock.now,
      retry: { ...clockedRetry(clock, []), methods: ['POST'] },
    });

    await expect(
      apiFetch('/write', { method: 'POST', headers: { [IDEMPOTENCY_KEY_HEADER]: 'k' } }),
    ).resolves.toHaveProperty('status', 201);
    expect(mock.requests).toHaveLength(2);
  });
});

describe('per-origin cooldown', () => {
  it('turns 50 concurrent calls after a 503 with Retry-After: 5 into no extra requests', async () => {
    vi.useFakeTimers({ now: START });
    let sent = 0;
    const fetch: FetchImplementation = () => {
      sent += 1;
      return Promise.resolve(
        sent === 1
          ? new Response(null, { status: 503, headers: { 'retry-after': '5' } })
          : new Response('{}'),
      );
    };
    const apiFetch = createApiFetch({ ...baseOptions, fetch });

    const first = apiFetch('/feed');
    await vi.advanceTimersByTimeAsync(0);
    const results = await Promise.allSettled(Array.from({ length: 50 }, () => apiFetch('/feed')));

    expect(sent).toBe(1);
    expect(results.every((result) => result.status === 'rejected')).toBe(true);
    expect(
      results.every(
        (result) => result.status === 'rejected' && isApiUnavailableError(result.reason),
      ),
    ).toBe(true);

    await vi.advanceTimersByTimeAsync(5_000);
    await expect(first).resolves.toHaveProperty('status', 200);
    await expect(apiFetch('/feed')).resolves.toHaveProperty('status', 200);
    expect(sent).toBe(3);
  });

  it('opens after 5 consecutive network failures and fails fast until the cooldown ends', async () => {
    const clock = manualClock();
    const mock = new MockFetch();
    for (let index = 0; index < 5; index += 1) {
      mock.enqueue(new TypeError('offline'));
    }
    mock.enqueueJson({ ok: true });
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      now: clock.now,
      retry: false,
      cooldown: { networkFailureCooldownMs: 10_000, random: () => 0 },
    });

    for (let index = 0; index < 5; index += 1) {
      await expect(apiFetch('/down')).rejects.toBeInstanceOf(NetworkError);
    }
    await expect(apiFetch('/down')).rejects.toMatchObject({ retryAt: START + 10_000 });
    expect(mock.requests).toHaveLength(5);

    clock.advance(10_000);
    await expect(apiFetch('/down')).resolves.toHaveProperty('status', 200);
  });

  it('resets the failure count on any response', async () => {
    const clock = manualClock();
    const mock = new MockFetch();
    for (let index = 0; index < 4; index += 1) {
      mock.enqueue(new TypeError('offline'));
    }
    mock.enqueue(new Response(null, { status: 500 }));
    for (let index = 0; index < 4; index += 1) {
      mock.enqueue(new TypeError('offline'));
    }
    mock.enqueueJson({ ok: true });
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      now: clock.now,
      retry: false,
    });

    for (let index = 0; index < 9; index += 1) {
      await apiFetch('/flaky').catch(() => undefined);
    }
    await expect(apiFetch('/flaky')).resolves.toHaveProperty('status', 200);
  });

  it('does not count caller aborts as network failures', async () => {
    const clock = manualClock();
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: hangingFetch(),
      now: clock.now,
      retry: false,
      cooldown: { networkFailureThreshold: 1, random: () => 0 },
    });
    const controller = new AbortController();
    const pending = apiFetch('/hang', { signal: controller.signal }).catch(
      (error: unknown) => error,
    );
    controller.abort();
    await expect(pending).resolves.toMatchObject({ aborted: true });

    const mock = new MockFetch().enqueueJson({});
    const next = createApiFetch({ ...baseOptions, fetch: mock.fetch, now: clock.now });
    await expect(next('/ok')).resolves.toHaveProperty('status', 200);
  });

  it('fails fast instead of sleeping through a network cooldown during retries', async () => {
    const clock = manualClock();
    const delays: number[] = [];
    const mock = new MockFetch().enqueue(new TypeError('offline')).enqueueJson({});
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      now: clock.now,
      retry: clockedRetry(clock, delays),
      cooldown: { networkFailureThreshold: 1, random: () => 0 },
    });

    await expect(apiFetch('/down')).rejects.toBeInstanceOf(ApiUnavailableError);
    expect(delays).toEqual([]);
    expect(mock.requests).toHaveLength(1);
  });

  it('keeps other origins callable', async () => {
    const clock = manualClock();
    const mock = new MockFetch()
      .enqueue(new Response(null, { status: 503, headers: { 'retry-after': '60' } }))
      .enqueueJson({ ok: true });
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      now: clock.now,
      retry: false,
    });

    await expect(apiFetch('/a')).rejects.toBeInstanceOf(HttpError);
    await expect(apiFetch('https://other.example.test/b')).resolves.toHaveProperty('status', 200);
    await expect(apiFetch('/a')).rejects.toBeInstanceOf(ApiUnavailableError);
  });

  it('can be disabled', async () => {
    const clock = manualClock();
    const mock = new MockFetch()
      .enqueue(new Response(null, { status: 503, headers: { 'retry-after': '60' } }))
      .enqueueJson({ ok: true });
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      now: clock.now,
      retry: false,
      cooldown: false,
    });

    await expect(apiFetch('/a')).rejects.toBeInstanceOf(HttpError);
    await expect(apiFetch('/a')).resolves.toHaveProperty('status', 200);
  });
});
