import { afterEach, describe, expect, it } from 'vitest';

import { isolateVariantEnvironment, variantCacheVersion } from './build-variant.js';

const ORIGINALS_KEY = Symbol.for('@expo/env.originalEnvBackup.v1');
const options = { publicInputs: ['EXPO_PUBLIC_TERMS_URL'] };

function isolated(environment: Record<string, string | undefined>) {
  isolateVariantEnvironment(environment, options);
  return environment;
}

afterEach(() => {
  Reflect.deleteProperty(globalThis, ORIGINALS_KEY);
});

describe('variant environment', () => {
  it('leaves a build without a variant alone', () => {
    const plain = { EXPO_PUBLIC_DEBUG: '1', __EXPO_ENV_LOADED: '["EXPO_PUBLIC_DEBUG"]' };
    expect(isolated({ ...plain })).toEqual(plain);
    expect(isolated({ ...plain, APP_VARIANT: ' ' })).toEqual({ ...plain, APP_VARIANT: ' ' });
  });

  it('drops inherited public variables that are no input', () => {
    expect(
      isolated({
        APP_VARIANT: 'lab',
        PATH: '/bin',
        BAUKIT_LAB_DOMAIN: 'lab.example.com',
        EXPO_PUBLIC_API_URL: 'https://api.example.test',
        EXPO_PUBLIC_LAB_OIDC_ISSUER: 'https://id.example.test',
        EXPO_PUBLIC_LAB_OIDC_CLIENT_ID: 'client',
        EXPO_PUBLIC_TERMS_URL: 'https://example.test/terms',
        EXPO_PUBLIC_DEBUG: '1',
      }),
    ).toEqual({
      APP_VARIANT: 'lab',
      PATH: '/bin',
      BAUKIT_LAB_DOMAIN: 'lab.example.com',
      EXPO_PUBLIC_API_URL: 'https://api.example.test',
      EXPO_PUBLIC_LAB_OIDC_ISSUER: 'https://id.example.test',
      EXPO_PUBLIC_LAB_OIDC_CLIENT_ID: 'client',
      EXPO_PUBLIC_TERMS_URL: 'https://example.test/terms',
      EXPO_NO_DOTENV: '1',
    });
  });

  it('drops an input that Expo marked as loaded from an env file', () => {
    const environment = isolated({
      APP_VARIANT: 'lab',
      EXPO_PUBLIC_API_URL: 'http://localhost:8080',
      EXPO_PUBLIC_TERMS_URL: 'https://example.test/terms',
      BAUKIT_LAB_DOMAIN: 'local.example.com',
      __EXPO_ENV_LOADED: '["EXPO_PUBLIC_API_URL","BAUKIT_LAB_DOMAIN"]',
    });
    expect(environment).not.toHaveProperty('EXPO_PUBLIC_API_URL');
    expect(environment).not.toHaveProperty('BAUKIT_LAB_DOMAIN');
    expect(environment).toHaveProperty('EXPO_PUBLIC_TERMS_URL', 'https://example.test/terms');
  });

  it('drops an input that Expo loaded without the marker and keeps the one from the shell', () => {
    const environment = {
      APP_VARIANT: 'lab',
      EXPO_PUBLIC_API_URL: 'https://api.example.test',
      EXPO_PUBLIC_TERMS_URL: 'http://localhost/terms',
    };
    const originals = new Map([
      ['EXPO_PUBLIC_API_URL', 'https://api.example.test'],
      ['EXPO_PUBLIC_TERMS_URL', undefined],
    ]);
    Reflect.set(globalThis, ORIGINALS_KEY, new WeakMap([[environment, originals]]));
    expect(isolated(environment)).toEqual({
      APP_VARIANT: 'lab',
      EXPO_PUBLIC_API_URL: 'https://api.example.test',
      EXPO_NO_DOTENV: '1',
    });
  });

  it('refuses a variant that an env file picked', () => {
    expect(() => isolated({ APP_VARIANT: 'dev', __EXPO_ENV_LOADED: '["APP_VARIANT"]' })).toThrow(
      'An env file sets APP_VARIANT',
    );
  });

  it.each(['{', '{"a":1}'])('refuses the marker %s, which it cannot read', (marker) => {
    expect(() => isolated({ APP_VARIANT: 'dev', __EXPO_ENV_LOADED: marker })).toThrow(
      '__EXPO_ENV_LOADED must be a JSON list',
    );
  });

  it('changes nothing in a second call', () => {
    const first = isolated({
      APP_VARIANT: 'dev',
      EXPO_PUBLIC_DEBUG: '1',
      EXPO_PUBLIC_TERMS_URL: 'https://example.test/terms',
      __EXPO_ENV_LOADED: '["EXPO_PUBLIC_DEBUG"]',
    });
    expect(isolated({ ...first })).toEqual(first);
  });

  it('gives every variant and set of public values its own Metro cache', () => {
    const url = 'https://api.example.test';
    const plain = variantCacheVersion({ EXPO_PUBLIC_API_URL: url });
    expect(plain).toBe(variantCacheVersion({ PATH: '/bin', EXPO_PUBLIC_API_URL: url }));
    expect(plain).not.toBe(variantCacheVersion({ EXPO_PUBLIC_API_URL: `${url}/v2` }));
    const dev = variantCacheVersion({ APP_VARIANT: 'dev', EXPO_PUBLIC_API_URL: url });
    expect(dev).toBe(
      variantCacheVersion({ EXPO_PUBLIC_API_URL: url, PATH: '/bin', APP_VARIANT: 'dev' }),
    );
    expect(dev).not.toBe(plain);
    expect(dev).not.toBe(variantCacheVersion({ APP_VARIANT: 'lab', EXPO_PUBLIC_API_URL: url }));
    expect(dev).not.toBe(variantCacheVersion({ APP_VARIANT: 'dev' }));
  });

  it('gives every app config its own Metro cache and leaves other variables out of its name', () => {
    const environment = { EXPO_PUBLIC_API_URL: 'https://api.example.test', API_TOKEN: 'private' };
    const first = variantCacheVersion(environment, { version: '1.0.0' });
    expect(first).toBe(variantCacheVersion(environment, { version: '1.0.0' }));
    expect(first).not.toBe(variantCacheVersion(environment, { version: '1.0.1' }));
    expect(first).not.toContain('private');
  });
});
