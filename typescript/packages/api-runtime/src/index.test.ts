import { describe, expect, it, vi } from 'vitest';

import {
  ApiError,
  HttpError,
  IDEMPOTENCY_KEY_HEADER,
  MockFetch,
  NetworkError,
  REQUEST_ID_HEADER,
  createApiFetch,
  createApiRuntime,
  isApiError,
  isHttpError,
  isNetworkError,
  normalizeResponseError,
  parseApiErrorEnvelope,
  resolveApiEnvironment,
  type UnauthorizedContext,
} from './index.js';

const baseOptions = { baseUrl: 'https://api.example.test/v1', environment: 'test' } as const;
const rustEnvelopeSample = {
  error: {
    code: 'validation_failed',
    message: 'The request is invalid',
    requestId: 'req-123',
    details: {},
  },
};

describe('configuration', () => {
  it('resolves a caller-provided environment map without ambient environment access', () => {
    expect(
      resolveApiEnvironment('staging', {
        production: 'https://api.example.test',
        staging: 'https://staging.example.test/',
      }),
    ).toEqual({ baseUrl: 'https://staging.example.test', environment: 'staging' });
    expect(() => resolveApiEnvironment('preview', {})).toThrow('Unknown API environment: preview');
  });

  it('resolves standalone relative paths against the configured base URL', async () => {
    const mock = new MockFetch().enqueueJson({ ok: true });
    const runtime = createApiRuntime({ ...baseOptions, fetch: mock.fetch, retry: false });
    await runtime.fetch('widgets');
    mock.assertRequest(0, { url: 'https://api.example.test/v1/widgets' });
  });
});

describe('Baukit error normalization', () => {
  it('parses the serialized Rust envelope shape', () => {
    const error = parseApiErrorEnvelope(rustEnvelopeSample, 400);
    expect(error).toBeInstanceOf(ApiError);
    expect(error).toMatchObject({
      code: 'validation_failed',
      details: {},
      kind: 'api',
      message: 'The request is invalid',
      requestId: 'req-123',
      status: 400,
    });
    expect(isApiError(error, 'validation_failed')).toBe(true);
    expect(isApiError(error, 'not_found')).toBe(false);
  });

  it('rejects lookalike and malformed envelopes', () => {
    expect(parseApiErrorEnvelope({ error: { ...rustEnvelopeSample.error } }, 400)).toBeInstanceOf(
      ApiError,
    );
    expect(
      parseApiErrorEnvelope({ error: { ...rustEnvelopeSample.error, request_id: 'wrong' } }, 400),
    ).toMatchObject({ requestId: 'req-123' });
    expect(
      parseApiErrorEnvelope(
        { error: { code: 'bad', message: 'Bad', request_id: 'snake', details: {} } },
        400,
      ),
    ).toBeNull();
    expect(
      parseApiErrorEnvelope({ error: { ...rustEnvelopeSample.error, details: [] } }, 400),
    ).toBeNull();
  });

  it('normalizes non-envelope JSON and non-JSON responses as HttpError', async () => {
    const jsonError = await normalizeResponseError(
      new Response(JSON.stringify({ message: 'upstream failed' }), {
        status: 500,
        headers: { [REQUEST_ID_HEADER]: 'header-request' },
      }),
    );
    expect(jsonError).toBeInstanceOf(HttpError);
    expect(jsonError).toMatchObject({
      body: { message: 'upstream failed' },
      kind: 'http',
      requestId: 'header-request',
      status: 500,
    });

    const textError = await normalizeResponseError(new Response('not json', { status: 502 }));
    expect(isHttpError(textError)).toBe(true);
    expect(textError).toMatchObject({ body: 'not json' });
  });

  it('normalizes transport failures without exposing raw fetch errors', async () => {
    const raw = new TypeError('Failed to fetch');
    const mock = new MockFetch().enqueue(raw);
    const apiFetch = createApiFetch({ ...baseOptions, fetch: mock.fetch, retry: false });

    const caught = await apiFetch('/widgets').catch((error: unknown) => error);
    expect(caught).toBeInstanceOf(NetworkError);
    expect(isNetworkError(caught)).toBe(true);
    expect(caught).toMatchObject({ aborted: false, cause: raw, kind: 'network' });
  });
});

describe('request decoration', () => {
  it('injects a fresh bearer token and request ID per request', async () => {
    const mock = new MockFetch().enqueueJson({}).enqueueJson({});
    const tokenProvider = vi
      .fn()
      .mockResolvedValueOnce('first-token')
      .mockResolvedValueOnce('second-token');
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      retry: false,
      tokenProvider,
    });

    await apiFetch('/one');
    await apiFetch('/two');

    expect(tokenProvider).toHaveBeenCalledTimes(2);
    expect(mock.request(0).headers.get('authorization')).toBe('Bearer first-token');
    expect(mock.request(1).headers.get('authorization')).toBe('Bearer second-token');
    const firstId = mock.request(0).headers.get(REQUEST_ID_HEADER);
    const secondId = mock.request(1).headers.get(REQUEST_ID_HEADER);
    expect(firstId).toMatch(
      /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/u,
    );
    expect(secondId).not.toBe(firstId);
  });

  it('does not inject authorization for a null token', async () => {
    const mock = new MockFetch().enqueueJson({});
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      retry: false,
      tokenProvider: () => Promise.resolve(null),
    });

    await apiFetch('/anonymous');
    expect(mock.request(0).headers.has('authorization')).toBe(false);
  });

  it('injects traceparent only when its optional provider is configured', async () => {
    const mock = new MockFetch().enqueueJson({}).enqueueJson({});
    await createApiFetch({ ...baseOptions, fetch: mock.fetch, retry: false })('/without-trace');
    await createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      retry: false,
      traceparentProvider: () => '00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01',
    })('/with-trace');

    expect(mock.request(0).headers.has('traceparent')).toBe(false);
    expect(mock.request(1).headers.get('traceparent')).toBe(
      '00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01',
    );
  });

  it('passes the request id it sends to the traceparent provider', async () => {
    const mock = new MockFetch().enqueueJson({});
    const seen: string[] = [];
    await createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      retry: false,
      traceparentProvider: (_request, context) => {
        seen.push(context.requestId);
        return null;
      },
    })('/traced');

    expect(seen).toEqual([mock.request(0).headers.get('x-request-id')]);
    expect(seen[0]).toMatch(/\S/);
  });

  it('fires the 401 hook with the normalized error before rejecting', async () => {
    const mock = new MockFetch().enqueueJson(rustEnvelopeSample, { status: 401 });
    const onUnauthorized = vi.fn();
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      onUnauthorized,
      retry: false,
    });

    await expect(apiFetch('/private')).rejects.toMatchObject({
      code: 'validation_failed',
      status: 401,
    });
    expect(onUnauthorized).toHaveBeenCalledOnce();
    expect(onUnauthorized).toHaveBeenCalledWith(
      expect.objectContaining({ canRetry: true, error: expect.any(ApiError) as ApiError }),
    );
  });

  it('reacquires credentials and replays one cloneable request after explicit consent', async () => {
    const mock = new MockFetch()
      .enqueueJson(rustEnvelopeSample, { status: 401 })
      .enqueueJson({ ok: true });
    const tokenProvider = vi
      .fn()
      .mockResolvedValueOnce('expired-token')
      .mockResolvedValue('fresh-token');
    const onUnauthorized = vi.fn().mockResolvedValue('retry-once');
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      onUnauthorized,
      retry: false,
      tokenProvider,
    });

    await expect(apiFetch('/private')).resolves.toHaveProperty('status', 200);
    expect(mock.requests).toHaveLength(2);
    expect(mock.request(0).headers.get('authorization')).toBe('Bearer expired-token');
    expect(mock.request(1).headers.get('authorization')).toBe('Bearer fresh-token');
    expect(tokenProvider).toHaveBeenCalledTimes(2);
    expect(onUnauthorized).toHaveBeenCalledOnce();
  });

  it('stops after the replay returns a second 401', async () => {
    const mock = new MockFetch()
      .enqueueJson(rustEnvelopeSample, { status: 401 })
      .enqueueJson(rustEnvelopeSample, { status: 401 });
    const onUnauthorized = vi.fn().mockReturnValue('retry-once');
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      onUnauthorized,
      retry: false,
    });

    await expect(apiFetch('/private')).rejects.toMatchObject({ status: 401 });
    expect(mock.requests).toHaveLength(2);
    expect(onUnauthorized).toHaveBeenCalledOnce();
  });

  it('notifies the product when the one credential replay is exhausted', async () => {
    const mock = new MockFetch()
      .enqueueJson(rustEnvelopeSample, { status: 401 })
      .enqueueJson(rustEnvelopeSample, { status: 401 });
    const onUnauthorizedExhausted = vi.fn();
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      onUnauthorized: () => 'retry-once',
      onUnauthorizedExhausted,
      sessionSubject: () => 'profile-a',
      retry: false,
    });

    await expect(apiFetch('/private')).rejects.toMatchObject({ status: 401 });
    expect(onUnauthorizedExhausted).toHaveBeenCalledOnce();
    expect(onUnauthorizedExhausted).toHaveBeenCalledWith(
      expect.objectContaining({ canRetry: false, error: expect.any(ApiError) as ApiError }),
    );
  });

  it('honors abort while unauthorized recovery is running', async () => {
    const controller = new AbortController();
    const mock = new MockFetch()
      .enqueueJson(rustEnvelopeSample, { status: 401 })
      .enqueueJson({ ok: true });
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      onUnauthorized: () => {
        controller.abort('stop recovery');
        return 'retry-once';
      },
      retry: false,
    });

    const caught = await apiFetch('/private', { signal: controller.signal }).catch(
      (error: unknown) => error,
    );
    expect(caught).toBeInstanceOf(NetworkError);
    expect(caught).toMatchObject({ aborted: true });
    expect(mock.requests).toHaveLength(1);
  });

  it('reports a non-cloneable request and preserves the original 401', async () => {
    class NonCloneableRequest extends Request {
      public override clone(): Request {
        throw new TypeError('body cannot be cloned');
      }
    }

    const mock = new MockFetch().enqueueJson(rustEnvelopeSample, { status: 401 });
    const onUnauthorized = vi.fn().mockReturnValue('retry-once');
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      onUnauthorized,
      requestConstructor: NonCloneableRequest,
      retry: false,
    });

    await expect(apiFetch('/private', { body: 'one-shot', method: 'POST' })).rejects.toMatchObject({
      status: 401,
    });
    expect(mock.requests).toHaveLength(1);
    expect(onUnauthorized).toHaveBeenCalledWith(expect.objectContaining({ canRetry: false }));
  });
});

describe('retry policy', () => {
  it('retries GET network errors and 502/503/504 using bounded exponential full jitter', async () => {
    const delays: number[] = [];
    const mock = new MockFetch()
      .enqueue(new TypeError('offline'))
      .enqueue(new Response(null, { status: 503 }))
      .enqueueJson({ ok: true });
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      retry: {
        baseDelayMs: 100,
        maxDelayMs: 150,
        maxRetries: 2,
        random: () => 1,
        sleep: (delay) => {
          delays.push(delay);
          return Promise.resolve();
        },
      },
    });

    await expect(apiFetch('/eventually')).resolves.toHaveProperty('status', 200);
    expect(mock.requests).toHaveLength(3);
    expect(delays).toEqual([100, 150]);
    expect(
      new Set(mock.requests.map((request) => request.headers.get(REQUEST_ID_HEADER))).size,
    ).toBe(1);
  });

  it.each(['POST', 'PATCH'] as const)(
    'never retries %s without an idempotency key',
    async (method) => {
      const mock = new MockFetch().enqueue(new TypeError('offline')).enqueueJson({ ok: true });
      const apiFetch = createApiFetch({
        ...baseOptions,
        fetch: mock.fetch,
        retry: { baseDelayMs: 0, methods: ['GET', method] },
      });

      await expect(apiFetch('/write', { method })).rejects.toBeInstanceOf(NetworkError);
      expect(mock.requests).toHaveLength(1);
    },
  );

  it.each(['POST', 'PATCH'] as const)(
    'retries opted-in %s with the same idempotency key',
    async (method) => {
      const mock = new MockFetch()
        .enqueue(new TypeError('offline'))
        .enqueue(new Response(null, { status: 503 }))
        .enqueueJson({ ok: true }, { status: 201 });
      const apiFetch = createApiFetch({
        ...baseOptions,
        fetch: mock.fetch,
        retry: { baseDelayMs: 0, methods: [method] },
      });

      await expect(
        apiFetch('/write', {
          body: '{"title":"standup"}',
          headers: { [IDEMPOTENCY_KEY_HEADER]: 'key-1' },
          method,
        }),
      ).resolves.toHaveProperty('status', 201);
      expect(mock.requests.map((request) => request.headers.get(IDEMPOTENCY_KEY_HEADER))).toEqual([
        'key-1',
        'key-1',
        'key-1',
      ]);
      await expect(mock.requests[2]?.text()).resolves.toBe('{"title":"standup"}');
    },
  );

  it('does not retry a keyed POST unless POST is opted in', async () => {
    const mock = new MockFetch().enqueue(new Response(null, { status: 503 })).enqueueJson({});
    const apiFetch = createApiFetch({ ...baseOptions, fetch: mock.fetch });

    await expect(
      apiFetch('/write', { headers: { [IDEMPOTENCY_KEY_HEADER]: 'key-1' }, method: 'POST' }),
    ).rejects.toMatchObject({ status: 503 });
    expect(mock.requests).toHaveLength(1);
  });

  it('defaults to GET/HEAD and permits explicit idempotent-method opt-in', async () => {
    const defaultMock = new MockFetch()
      .enqueue(new Response(null, { status: 503 }))
      .enqueueJson({});
    await expect(
      createApiFetch({ ...baseOptions, fetch: defaultMock.fetch })('/put', { method: 'PUT' }),
    ).rejects.toMatchObject({ status: 503 });
    expect(defaultMock.requests).toHaveLength(1);

    const optInMock = new MockFetch().enqueue(new Response(null, { status: 504 })).enqueueJson({});
    await expect(
      createApiFetch({
        ...baseOptions,
        fetch: optInMock.fetch,
        retry: { baseDelayMs: 0, methods: ['PUT'] },
      })('/put', { method: 'PUT' }),
    ).resolves.toHaveProperty('status', 200);
    expect(optInMock.requests).toHaveLength(2);
  });

  it('never retries 4xx responses', async () => {
    const mock = new MockFetch().enqueueJson(rustEnvelopeSample, { status: 429 }).enqueueJson({});
    const apiFetch = createApiFetch({ ...baseOptions, fetch: mock.fetch });

    await expect(apiFetch('/limited')).rejects.toBeInstanceOf(ApiError);
    expect(mock.requests).toHaveLength(1);
  });

  it('aborts during backoff and does not make another attempt', async () => {
    const controller = new AbortController();
    const mock = new MockFetch().enqueue(new Response(null, { status: 503 })).enqueueJson({});
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      retry: {
        sleep: async (_delay, signal) => {
          await Promise.resolve();
          controller.abort('stop');
          signal?.throwIfAborted();
        },
      },
    });

    const caught = await apiFetch('/slow', { signal: controller.signal }).catch(
      (error: unknown) => error,
    );
    expect(caught).toBeInstanceOf(NetworkError);
    expect(caught).toMatchObject({ aborted: true });
    expect(mock.requests).toHaveLength(1);
  });
});

describe('MockFetch assertions', () => {
  it('queues responses and asserts recorded requests', async () => {
    const mock = new MockFetch().enqueueJson({ ok: true });
    await mock.fetch('https://api.example.test/ping', { headers: { 'x-test': 'yes' } });
    expect(() => {
      mock.assertRequest(0, {
        headers: { 'x-test': 'yes' },
        method: 'GET',
        url: 'https://api.example.test/ping',
      });
    }).not.toThrow();
    expect(() => {
      mock.assertQueueEmpty();
    }).not.toThrow();
  });
});

describe('profile erasure fence', () => {
  const erased = { error: { ...rustEnvelopeSample.error, code: 'profile_erased' } };
  it('skips refresh and preserves the response body for the erasure observer', async () => {
    const mock = new MockFetch().enqueueJson(erased, { status: 401 });
    const onUnauthorized = vi.fn().mockReturnValue('retry-once');
    const onUnauthorizedExhausted = vi.fn();
    const onProfileErased = vi.fn(async ({ response, canRetry }: UnauthorizedContext) => {
      expect(canRetry).toBe(false);
      expect(await response.json()).toEqual(erased);
    });
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      onUnauthorized,
      onUnauthorizedExhausted,
      onProfileErased,
      sessionSubject: () => 'profile-a',
    });
    await expect(apiFetch('/me')).rejects.toMatchObject({
      kind: 'api',
      status: 401,
      code: 'profile_erased',
      details: {},
    });
    expect(onProfileErased).toHaveBeenCalledOnce();
    expect(onUnauthorized).not.toHaveBeenCalled();
    expect(onUnauthorizedExhausted).not.toHaveBeenCalled();
    expect(mock.requests).toHaveLength(1);
  });
  it('skips the exhausted observer when the replay encounters an erased profile', async () => {
    const mock = new MockFetch()
      .enqueueJson(rustEnvelopeSample, { status: 401 })
      .enqueueJson(erased, { status: 401 });
    const onUnauthorizedExhausted = vi.fn();
    const onProfileErased = vi.fn();
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      onUnauthorized: () => 'retry-once',
      onUnauthorizedExhausted,
      onProfileErased,
      sessionSubject: () => 'profile-a',
    });
    await expect(apiFetch('/me')).rejects.toMatchObject({ code: 'profile_erased' });
    expect(onProfileErased).toHaveBeenCalledOnce();
    expect(onUnauthorizedExhausted).not.toHaveBeenCalled();
    expect(mock.requests).toHaveLength(2);
  });
  it.each([false, true])('preserves the API error when the handler throws: %s', async (throws) => {
    const mock = new MockFetch().enqueueJson(erased, { status: 401 });
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      sessionSubject: () => 'profile-a',
      ...(throws
        ? {
            onProfileErased: () => {
              throw new Error('cleanup failed');
            },
          }
        : {}),
    });
    await expect(apiFetch('/me')).rejects.toMatchObject({ code: 'profile_erased' });
    expect(mock.requests).toHaveLength(1);
  });
  it.each([
    ['a plain 401', ''],
    ['another code', JSON.stringify(rustEnvelopeSample)],
    ['non-JSON', 'Unauthorized'],
  ])('refreshes %s', async (_label, body) => {
    const mock = new MockFetch()
      .enqueue(() => new Response(body, { status: 401 }))
      .enqueueJson({ ok: true });
    const onUnauthorized = vi.fn().mockReturnValue('retry-once');
    const onProfileErased = vi.fn();
    const apiFetch = createApiFetch({
      ...baseOptions,
      fetch: mock.fetch,
      onUnauthorized,
      onProfileErased,
      sessionSubject: () => 'profile-a',
    });
    await expect(apiFetch('/me')).resolves.toHaveProperty('status', 200);
    expect(onUnauthorized).toHaveBeenCalledOnce();
    expect(onProfileErased).not.toHaveBeenCalled();
    expect(mock.requests).toHaveLength(2);
  });
});
