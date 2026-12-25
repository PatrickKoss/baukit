import { readFileSync } from 'node:fs';

import { afterEach, describe, expect, it, vi } from 'vitest';

import { CACHE_STRATEGIES } from './cache-strategy.js';
import {
  createFetchListener,
  type FetchLikeRequest,
  type FetchListenerOptions,
} from './fetch-handler.js';

const APP_ORIGIN = 'https://app.example.com';
const CDN_ORIGIN = 'https://cdn.example.com';
const WEB_IMAGE_CONFIG = new URL(
  '../../../../templates/web/web/nginx/default.conf',
  import.meta.url,
);
const SHELL = '/index.html';

interface Answer {
  readonly body: string;
  readonly headers: Headers;
  readonly type: string;
  readonly redirected: boolean;
}

type Options = Partial<Omit<FetchListenerOptions<FetchLikeRequest, Answer>, 'ports'>>;

function answer(body: string, overrides: Partial<Answer> = {}): Answer {
  return { body, headers: new Headers(), type: 'basic', redirected: false, ...overrides };
}

function cacheControl(value: string): Partial<Answer> {
  return { headers: new Headers({ 'Cache-Control': value }) };
}

/** The header with which the generated web image serves the runtime configuration. */
function runtimeConfigHeader(): Partial<Answer> {
  const value = /location = \/runtime-config\.json \{[^}]*add_header Cache-Control "([^"]+)"/.exec(
    readFileSync(WEB_IMAGE_CONFIG, 'utf8'),
  )?.[1];
  if (value === undefined) {
    throw new Error('the web image sets no Cache-Control for /runtime-config.json');
  }
  return cacheControl(value);
}

function page(path: string): FetchLikeRequest {
  return { url: `${APP_ORIGIN}${path}`, mode: 'navigate' };
}

/** A worker over one cache that keeps every answer the listener hands to it. */
function worker(options: Options = {}, stored: Readonly<Record<string, string>> = {}) {
  const cache = new Map(Object.entries(stored).map(([key, body]) => [key, answer(body)]));
  const network = vi.fn<() => Promise<Answer>>(() => Promise.resolve(answer('network')));
  const isCacheable = vi.fn(() => true);
  const listener = createFetchListener<FetchLikeRequest, Answer>({
    appOrigin: APP_ORIGIN,
    ...options,
    ports: {
      fetch: network,
      matchCache: (request) =>
        Promise.resolve(cache.get(typeof request === 'string' ? request : request.url)),
      putCache: (_strategy, request, response) => {
        cache.set(request.url, response);
        return Promise.resolve();
      },
      isCacheable,
      cloneResponse: (response) => ({ ...response }),
    },
  });
  const open = (request: FetchLikeRequest): Promise<string> | undefined => {
    let body: Promise<string> | undefined;
    listener({
      request,
      respondWith: (response) => {
        body = response.then((value) => value.body);
      },
    });
    return body;
  };
  return { cache, isCacheable, network, open, keys: () => [...cache.keys()] };
}

afterEach(() => {
  vi.useRealTimers();
});

describe('the address of a page', () => {
  it.each([
    '/callback?code=secret&state=s',
    '/invite/secret',
    '/plans',
    '/api/v1/export?code=secret',
  ])('is not kept for %s', async (path) => {
    for (const strategy of Object.values(CACHE_STRATEGIES)) {
      for (const fallback of [{}, { navigationFallback: SHELL }]) {
        const { keys, open } = worker({
          defaultStrategy: strategy,
          apiStrategy: strategy,
          ...fallback,
        });
        await open(page(path));
        expect(keys(), strategy).toEqual([]);
      }
    }
  });

  it('is not kept when the answer arrives after the timeout', async () => {
    vi.useFakeTimers();
    const { keys, network, open } = worker(
      { navigationTimeoutFallback: SHELL },
      { [SHELL]: 'shell' },
    );
    let respond: (value: Answer) => void = () => undefined;
    network.mockReturnValue(
      new Promise((resolve) => {
        respond = resolve;
      }),
    );

    const body = open(page('/callback?code=secret'));
    await vi.advanceTimersByTimeAsync(4_000);
    await expect(body).resolves.toBe('shell');
    respond(answer('late'));
    await vi.advanceTimersByTimeAsync(0);

    expect(keys()).toEqual([SHELL]);
  });

  it('does not bring back an answer that an earlier worker kept', async () => {
    const path = '/callback?code=secret';
    const { network, open } = worker(
      { navigationFallback: SHELL },
      { [`${APP_ORIGIN}${path}`]: 'old', [SHELL]: 'shell' },
    );
    network.mockRejectedValue(new Error('offline'));
    await expect(open(page(path))).resolves.toBe('shell');
    expect(worker({}, { [`${APP_ORIGIN}${path}`]: 'old' }).open(page(path))).toBeUndefined();
  });
});

describe('storedPaths', () => {
  const RUNTIME_CONFIG = '/runtime-config.json';
  const options = { storedPaths: ['/plans', RUNTIME_CONFIG, '/api/v1/plans'] };
  const requests = [
    ['a page', page('/plans')],
    ['the runtime configuration', { url: `${APP_ORIGIN}${RUNTIME_CONFIG}` }],
    ['an API read', { url: `${APP_ORIGIN}/api/v1/plans` }],
  ] as const;

  it.each(requests)('starts offline with %s that says no-store', async (_name, request) => {
    const { keys, network, open } = worker(options);
    network.mockResolvedValue(answer('online', runtimeConfigHeader()));
    await expect(open(request)).resolves.toBe('online');
    expect(keys()).toEqual([request.url]);

    network.mockResolvedValue(answer('newer', runtimeConfigHeader()));
    await expect(open(request)).resolves.toBe('newer');

    network.mockRejectedValue(new Error('offline'));
    await expect(open(request)).resolves.toBe('newer');
  });

  it('replaces the stored copy with an answer that arrives after the timeout', async () => {
    vi.useFakeTimers();
    const request = { url: `${APP_ORIGIN}${RUNTIME_CONFIG}` };
    const { network, open } = worker(options, { [request.url]: 'stored' });
    let respond: (value: Answer) => void = () => undefined;
    network.mockReturnValueOnce(
      new Promise((resolve) => {
        respond = resolve;
      }),
    );

    const slow = open(request);
    await vi.advanceTimersByTimeAsync(4_000);
    await expect(slow).resolves.toBe('stored');
    respond(answer('late', runtimeConfigHeader()));
    await vi.advanceTimersByTimeAsync(0);

    network.mockRejectedValue(new Error('offline'));
    await expect(open(request)).resolves.toBe('late');
  });

  it('keeps the served copy and reports the late request when that fails', async () => {
    vi.useFakeTimers();
    const request = { url: `${APP_ORIGIN}${RUNTIME_CONFIG}` };
    const onRevalidateError = vi.fn();
    const { network, open } = worker(
      { ...options, onRevalidateError },
      { [request.url]: 'stored' },
    );
    const failure = new Error('connection lost');
    let fail: (error: Error) => void = () => undefined;
    network.mockReturnValueOnce(
      new Promise((_resolve, reject) => {
        fail = reject;
      }),
    );

    const body = open(request);
    await vi.advanceTimersByTimeAsync(4_000);
    await expect(body).resolves.toBe('stored');
    fail(failure);
    await vi.advanceTimersByTimeAsync(0);
    expect(onRevalidateError).toHaveBeenCalledWith(failure);

    network.mockRejectedValue(new Error('offline'));
    await expect(open(request)).resolves.toBe('stored');
  });

  it('keeps a private answer when the path is listed', async () => {
    const { keys, network, open } = worker(options);
    network.mockResolvedValue(answer('network', cacheControl('private')));
    await open(page('/plans'));
    expect(keys()).toEqual([`${APP_ORIGIN}/plans`]);
  });

  it.each(['?code=secret', '#access_token=secret', '/7', '/'])(
    'does not keep a listed path followed by %s',
    async (suffix) => {
      const { keys, open } = worker(options);
      await open(page(`/plans${suffix}`));
      await open({ url: `${APP_ORIGIN}/api/v1/plans${suffix}` });
      expect(keys()).toEqual([]);
    },
  );

  it.each([
    ['a followed redirect', { redirected: true }],
    ['a redirect for the browser', { type: 'opaqueredirect' }],
    ['headers the worker cannot read', { type: 'opaque' }],
  ])('does not keep %s', async (_name, overrides) => {
    const { keys, network, open } = worker(options);
    network.mockResolvedValue(answer('network', overrides));
    for (const [, request] of requests) {
      await open(request);
    }
    expect(keys()).toEqual([]);
  });

  it('does not keep what isCacheable, a session route or a credential forbids', async () => {
    const { isCacheable, keys, open } = worker({
      storedPaths: ['/plans', '/auth/session/refresh', '/sync'],
      neverCachedPathPrefixes: ['/sync'],
    });
    isCacheable.mockReturnValueOnce(false);
    await open(page('/plans'));
    await open({ url: `${APP_ORIGIN}/auth/session/refresh` });
    await open({ url: `${APP_ORIGIN}/sync` });
    await open({ url: `${APP_ORIGIN}/plans`, headers: new Headers({ Authorization: 'Bearer t' }) });
    expect(keys()).toEqual([]);
  });

  it('means a path of the app, not of a named origin', () => {
    const { open } = worker({ ...options, cachedOrigins: [CDN_ORIGIN] });
    expect(open({ url: `${CDN_ORIGIN}/plans` })).toBeUndefined();
  });
});

describe('a read that is neither a page nor a static file', () => {
  const READS = ['/api/v1/invites/secret', '/api/v1/plans?code=secret', '/invite/secret'];

  it.each(READS)('is left to the browser by default for %s', (path) => {
    const { network, open } = worker();
    expect(open({ url: `${APP_ORIGIN}${path}` })).toBeUndefined();
    expect(network).not.toHaveBeenCalled();
  });

  it('is kept by a strategy that the app chooses, but never with a query', async () => {
    for (const strategy of [
      CACHE_STRATEGIES.cacheFirst,
      CACHE_STRATEGIES.networkFirst,
      CACHE_STRATEGIES.staleWhileRevalidate,
    ]) {
      const { keys, open } = worker({ apiStrategy: strategy, defaultStrategy: strategy });
      for (const path of ['/api/v1/plans', '/plans']) {
        await open({ url: `${APP_ORIGIN}${path}` });
        expect(open({ url: `${APP_ORIGIN}${path}?code=secret` })).toBeUndefined();
      }
      expect(keys(), strategy).toEqual([`${APP_ORIGIN}/api/v1/plans`, `${APP_ORIGIN}/plans`]);
    }
  });
});

describe('an answer that must not be kept', () => {
  const REQUESTS = [
    ['cache-first', CACHE_STRATEGIES.cacheFirst],
    ['network-first', CACHE_STRATEGIES.networkFirst],
    ['stale-while-revalidate', CACHE_STRATEGIES.staleWhileRevalidate],
  ] as const;
  const ANSWERS = [
    ['no-store', cacheControl('no-store')],
    ['private', cacheControl('private')],
    ['no-store in a list', cacheControl('max-age=0, NO-STORE ,must-revalidate')],
    ['a signed media grant', cacheControl('private, max-age=300, must-revalidate')],
    ['private with fields', cacheControl('max-age=60, Private="Set-Cookie, X-User"')],
    ['a redirect that was followed', { redirected: true }],
    ['a redirect for the browser', { type: 'opaqueredirect' }],
    ['headers the worker cannot read', { type: 'opaque' }],
  ] as const;

  it.each(
    REQUESTS.flatMap(([name, strategy]) =>
      ANSWERS.map(([reason, overrides]) => ({ name, strategy, reason, overrides })),
    ),
  )('is not kept by $name for $reason', async ({ strategy, overrides }) => {
    const { keys, network, open } = worker({
      staticStrategy: strategy,
      apiStrategy: strategy,
      defaultStrategy: strategy,
    });
    network.mockResolvedValue(answer('network', overrides));

    await expect(open({ url: `${APP_ORIGIN}/icon.png` })).resolves.toBe('network');
    await expect(open({ url: `${APP_ORIGIN}/api/v1/plans` })).resolves.toBe('network');
    await expect(open({ url: `${APP_ORIGIN}/plans` })).resolves.toBe('network');

    expect(keys()).toEqual([]);
  });

  it('is kept with a header that allows it, unless isCacheable refuses', async () => {
    const icon = { url: `${APP_ORIGIN}/icon.png` };
    const { isCacheable, keys, network, open } = worker();
    network.mockResolvedValue(
      answer('network', cacheControl('public, max-age=60, x-no-store, no-cache="private"')),
    );
    isCacheable.mockReturnValueOnce(false);

    await open(icon);
    expect(keys()).toEqual([]);
    await open(icon);
    expect(keys()).toEqual([icon.url]);
  });
});

describe('a request to another origin', () => {
  const LOGO = { url: `${CDN_ORIGIN}/logo.png`, destination: 'image' };

  it('is left to the browser', () => {
    const { keys, network, open } = worker();
    for (const url of [LOGO.url, 'https://api.example.com/api/v1/plans?code=secret']) {
      expect(open({ url })).toBeUndefined();
    }
    expect(network).not.toHaveBeenCalled();
    expect(keys()).toEqual([]);
  });

  it('is answered for an origin that the app names', async () => {
    const { keys, open } = worker({ cachedOrigins: [`${CDN_ORIGIN}/`] });
    await expect(open(LOGO)).resolves.toBe('network');
    expect(keys()).toEqual([LOGO.url]);
  });
});

describe('a page on a slow network', () => {
  const OFFLINE = '/offline.html';
  const shell = { [SHELL]: 'shell', [OFFLINE]: 'offline page' };

  async function openSlowly(options: Options, stored: Readonly<Record<string, string>>) {
    vi.useFakeTimers();
    const { network, open } = worker(
      { navigationFallback: OFFLINE, networkTimeoutMs: 100, ...options },
      stored,
    );
    let respond: (value: Answer) => void = () => undefined;
    network.mockReturnValue(
      new Promise((resolve) => {
        respond = resolve;
      }),
    );
    const body = open(page('/plans'));
    await vi.advanceTimersByTimeAsync(100);
    respond(answer('slow'));
    return body;
  }

  it.each([
    ['navigationTimeoutFallback', { navigationTimeoutFallback: SHELL }, shell, 'shell'],
    ['the network without that option', {}, shell, 'slow'],
    [
      'the network when that page is not stored',
      { navigationTimeoutFallback: SHELL },
      { [OFFLINE]: 'offline page' },
      'slow',
    ],
    [
      'its own copy first',
      { navigationTimeoutFallback: SHELL, storedPaths: ['/plans'] },
      { ...shell, [`${APP_ORIGIN}/plans`]: 'page' },
      'page',
    ],
  ])('gets %s', async (_name, options, stored, expected) => {
    await expect(openSlowly(options, stored)).resolves.toBe(expected);
  });

  it.each([
    ['there is no page for a timeout', {}],
    ['the page for a timeout is not stored', { navigationTimeoutFallback: SHELL }],
  ])('gets navigationFallback when the network fails late and %s', async (_name, options) => {
    vi.useFakeTimers();
    const { network, open } = worker(
      { navigationFallback: OFFLINE, networkTimeoutMs: 100, ...options },
      { [OFFLINE]: 'offline page' },
    );
    network.mockReturnValue(
      new Promise((_resolve, reject) => {
        setTimeout(() => {
          reject(new Error('connection lost'));
        }, 30_000);
      }),
    );
    const body = open(page('/plans'));
    const seen = expect(body).resolves.toBe('offline page');
    await vi.advanceTimersByTimeAsync(30_000);
    await seen;
  });

  it('gets navigationFallback when the network fails, not the page for a timeout', async () => {
    const { network, open } = worker(
      { navigationFallback: OFFLINE, navigationTimeoutFallback: SHELL },
      shell,
    );
    network.mockRejectedValue(new Error('offline'));
    await expect(open(page('/plans'))).resolves.toBe('offline page');
  });

  it('gets navigationFallback when the network fails and there is no other option', async () => {
    const { network, open } = worker({ navigationFallback: OFFLINE }, shell);
    network.mockRejectedValue(new Error('offline'));
    await expect(open(page('/plans'))).resolves.toBe('offline page');
  });
});

it('never answers a stored path that is not a page with a fallback page', async () => {
  vi.useFakeTimers();
  const request = { url: `${APP_ORIGIN}/runtime-config.json` };
  const { network, open } = worker(
    {
      navigationFallback: SHELL,
      navigationTimeoutFallback: SHELL,
      storedPaths: ['/runtime-config.json'],
    },
    { [SHELL]: 'shell' },
  );
  network.mockReturnValueOnce(
    new Promise((resolve) => {
      setTimeout(() => {
        resolve(answer('slow', { redirected: true }));
      }, 5_000);
    }),
  );
  const body = open(request);
  await vi.advanceTimersByTimeAsync(5_000);
  await expect(body).resolves.toBe('slow');

  network.mockRejectedValue(new Error('offline'));
  await expect(open(request)).rejects.toThrow('offline');
});
