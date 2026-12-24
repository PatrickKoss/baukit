import { describe, expect, it } from 'vitest';

import {
  CACHE_STRATEGIES,
  createCacheStrategyDecider,
  decideCacheStrategy,
} from './cache-strategy.js';

const APP_ORIGIN = 'https://app.example.com';
const OPTIONS = { appOrigin: APP_ORIGIN };

describe('decideCacheStrategy', () => {
  it('leaves non-GET methods to the browser', () => {
    for (const method of ['POST', 'put', 'DELETE', 'PATCH']) {
      expect(decideCacheStrategy({ url: `${APP_ORIGIN}/plans`, method }, OPTIONS)).toBe(
        CACHE_STRATEGIES.browser,
      );
    }
  });

  it('defaults to GET when the method is omitted', () => {
    expect(decideCacheStrategy({ url: `${APP_ORIGIN}/icon.png` }, OPTIONS)).toBe(
      CACHE_STRATEGIES.cacheFirst,
    );
  });

  it('leaves API reads to the browser by default', () => {
    for (const path of ['/api', '/api/v1/me', '/api/v1/sync']) {
      expect(decideCacheStrategy({ url: `${APP_ORIGIN}${path}` }, OPTIONS)).toBe(
        CACHE_STRATEGIES.browser,
      );
    }
  });

  it('does not treat a path that merely shares a prefix as an API path', () => {
    expect(
      decideCacheStrategy({ url: `${APP_ORIGIN}/apiary/photo.png`, destination: 'image' }, OPTIONS),
    ).toBe(CACHE_STRATEGIES.cacheFirst);
  });

  it('never caches a configured sync path and its subpaths', () => {
    const options = { appOrigin: APP_ORIGIN, neverCachedPathPrefixes: ['/api/v1/sync'] };
    expect(decideCacheStrategy({ url: `${APP_ORIGIN}/api/v1/sync` }, options)).toBe(
      CACHE_STRATEGIES.networkOnly,
    );
    expect(decideCacheStrategy({ url: `${APP_ORIGIN}/api/v1/sync/pull?since=12` }, options)).toBe(
      CACHE_STRATEGIES.networkOnly,
    );
    expect(
      decideCacheStrategy({ url: `${APP_ORIGIN}/api/v1/sync/push`, method: 'POST' }, options),
    ).toBe(CACHE_STRATEGIES.browser);
  });

  it('keeps browser session routes network-only on every origin it answers, whatever the options say', () => {
    const options = {
      appOrigin: APP_ORIGIN,
      cachedOrigins: ['https://api.example.com'],
      storedPaths: ['/auth/session', '/auth/session/refresh'],
      apiPathPrefixes: ['/auth'],
      apiStrategy: CACHE_STRATEGIES.cacheFirst,
      defaultStrategy: CACHE_STRATEGIES.cacheFirst,
    };
    for (const url of [
      `${APP_ORIGIN}/auth/session`,
      `${APP_ORIGIN}/auth/session/refresh`,
      'https://api.example.com/auth/session/exchange',
    ]) {
      expect(decideCacheStrategy({ url }, options)).toBe(CACHE_STRATEGIES.networkOnly);
    }
    expect(decideCacheStrategy({ url: `${APP_ORIGIN}/auth/sessions` }, options)).toBe(
      CACHE_STRATEGIES.cacheFirst,
    );
  });

  it('never caches a request that carries an Authorization header', () => {
    const headers = new Headers({ Authorization: 'Bearer token' });
    for (const url of [`${APP_ORIGIN}/api/v1/me`, `${APP_ORIGIN}/logo.png`, `${APP_ORIGIN}/`]) {
      expect(decideCacheStrategy({ url, headers }, OPTIONS)).toBe(CACHE_STRATEGIES.networkOnly);
    }
    expect(
      decideCacheStrategy({ url: `${APP_ORIGIN}/logo.png`, headers: new Headers() }, OPTIONS),
    ).toBe(CACHE_STRATEGIES.cacheFirst);
  });

  it('accepts a trailing slash on a configured prefix', () => {
    const options = { appOrigin: APP_ORIGIN, neverCachedPathPrefixes: ['/api/v1/sync/'] };
    expect(decideCacheStrategy({ url: `${APP_ORIGIN}/api/v1/sync` }, options)).toBe(
      CACHE_STRATEGIES.networkOnly,
    );
  });

  it('ignores an empty prefix entry', () => {
    const options = { appOrigin: APP_ORIGIN, neverCachedPathPrefixes: [''] };
    expect(decideCacheStrategy({ url: `${APP_ORIGIN}/plans` }, options)).toBe(
      CACHE_STRATEGIES.browser,
    );
  });

  it('answers a navigation only when there is a fallback', () => {
    const request = { url: `${APP_ORIGIN}/report.json`, mode: 'navigate' };
    expect(decideCacheStrategy(request, OPTIONS)).toBe(CACHE_STRATEGIES.browser);
    expect(decideCacheStrategy(request, { ...OPTIONS, navigationFallback: '/index.html' })).toBe(
      CACHE_STRATEGIES.networkFirst,
    );
  });

  it('uses cache-first for same-origin static destinations', () => {
    for (const destination of ['audio', 'font', 'image', 'script', 'style', 'video', 'worker']) {
      expect(decideCacheStrategy({ url: `${APP_ORIGIN}/asset`, destination }, OPTIONS)).toBe(
        CACHE_STRATEGIES.cacheFirst,
      );
    }
  });

  it('uses cache-first for same-origin static extensions without a destination', () => {
    expect(decideCacheStrategy({ url: `${APP_ORIGIN}/icon-512.png` }, OPTIONS)).toBe(
      CACHE_STRATEGIES.cacheFirst,
    );
    expect(decideCacheStrategy({ url: `${APP_ORIGIN}/manifest.webmanifest` }, OPTIONS)).toBe(
      CACHE_STRATEGIES.cacheFirst,
    );
    expect(decideCacheStrategy({ url: `${APP_ORIGIN}/app.a1b2c3.JS` }, OPTIONS)).toBe(
      CACHE_STRATEGIES.cacheFirst,
    );
    expect(decideCacheStrategy({ url: `${APP_ORIGIN}/bundle.js?v=3` }, OPTIONS)).toBe(
      CACHE_STRATEGIES.cacheFirst,
    );
  });

  it('does not read an extension out of a directory segment or a dotfile', () => {
    expect(decideCacheStrategy({ url: `${APP_ORIGIN}/v1.2/plans` }, OPTIONS)).toBe(
      CACHE_STRATEGIES.browser,
    );
    expect(decideCacheStrategy({ url: `${APP_ORIGIN}/.png` }, OPTIONS)).toBe(
      CACHE_STRATEGIES.browser,
    );
    expect(decideCacheStrategy({ url: `${APP_ORIGIN}/plans` }, OPTIONS)).toBe(
      CACHE_STRATEGIES.browser,
    );
  });

  it('uses cache-first for a configured static path prefix with no extension', () => {
    const options = { appOrigin: APP_ORIGIN, staticPathPrefixes: ['/_expo/static/'] };
    expect(decideCacheStrategy({ url: `${APP_ORIGIN}/_expo/static/js/web/app` }, options)).toBe(
      CACHE_STRATEGIES.cacheFirst,
    );
  });

  it('treats another origin like the app only when it is named', () => {
    const logo = { url: 'https://cdn.example.com/logo.png', destination: 'image' };
    expect(decideCacheStrategy(logo, OPTIONS)).toBe(CACHE_STRATEGIES.browser);
    expect(
      decideCacheStrategy(logo, { ...OPTIONS, cachedOrigins: ['https://cdn.example.com'] }),
    ).toBe(CACHE_STRATEGIES.cacheFirst);
  });

  it('accepts an app origin with a trailing slash', () => {
    expect(
      decideCacheStrategy({ url: `${APP_ORIGIN}/icon.png` }, { appOrigin: `${APP_ORIGIN}/` }),
    ).toBe(CACHE_STRATEGIES.cacheFirst);
  });

  it('resolves a relative URL against the app origin', () => {
    expect(decideCacheStrategy({ url: '/icon-192.png', destination: 'image' }, OPTIONS)).toBe(
      CACHE_STRATEGIES.cacheFirst,
    );
  });

  it('honors overridden strategies and destination lists', () => {
    const options = {
      appOrigin: APP_ORIGIN,
      apiPathPrefixes: ['/graphql'],
      apiStrategy: CACHE_STRATEGIES.networkOnly,
      staticStrategy: CACHE_STRATEGIES.staleWhileRevalidate,
      defaultStrategy: CACHE_STRATEGIES.staleWhileRevalidate,
      staticDestinations: ['image'],
      staticExtensions: ['png'],
    } as const;

    expect(decideCacheStrategy({ url: `${APP_ORIGIN}/graphql` }, options)).toBe(
      CACHE_STRATEGIES.networkOnly,
    );
    expect(decideCacheStrategy({ url: `${APP_ORIGIN}/api/v1/me` }, options)).toBe(
      CACHE_STRATEGIES.staleWhileRevalidate,
    );
    expect(decideCacheStrategy({ url: `${APP_ORIGIN}/logo.png` }, options)).toBe(
      CACHE_STRATEGIES.staleWhileRevalidate,
    );
    expect(
      decideCacheStrategy({ url: `${APP_ORIGIN}/app.js`, destination: 'script' }, options),
    ).toBe(CACHE_STRATEGIES.staleWhileRevalidate);
  });
});

describe('createCacheStrategyDecider', () => {
  it('binds options once and classifies many requests', () => {
    const decide = createCacheStrategyDecider({
      appOrigin: APP_ORIGIN,
      navigationFallback: '/index.html',
      neverCachedPathPrefixes: ['/api/v1/sync'],
    });

    expect(decide({ url: `${APP_ORIGIN}/api/v1/sync/pull` })).toBe(CACHE_STRATEGIES.networkOnly);
    expect(decide({ url: `${APP_ORIGIN}/icon.png` })).toBe(CACHE_STRATEGIES.cacheFirst);
    expect(decide({ url: `${APP_ORIGIN}/plans`, mode: 'navigate' })).toBe(
      CACHE_STRATEGIES.networkFirst,
    );
  });
});
