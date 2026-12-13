import { afterEach, describe, expect, it, vi } from 'vitest';

import { loadRuntimeConfig, parseRuntimeConfig, RuntimeConfigError } from './runtime-config';

const VALID = {
  apiUrl: 'https://api.example.test',
  posthogHost: 'https://eu.posthog.example.test',
  imprintUrl: 'https://example.test/imprint',
{% if context.auth_oidc %}  oidcIssuer: 'https://login.example.test/realms/product',
  oidcOfflineAccess: false,
{% elif context.auth_clerk %}  clerkPublishableKey: 'pk_test_example',
{% elif context.auth_workos %}  workosClientId: 'client_123',
{% endif %}};

function jsonResponse(body: string, status = 200): Response {
  return new Response(body, { status, headers: { 'Content-Type': 'application/json' } });
}

afterEach(() => {
  vi.doUnmock('./runtime-config');
  vi.resetModules();
});

describe('parseRuntimeConfig', () => {
  it('reads the values the server sent and leaves the unset ones undefined', () => {
    expect(parseRuntimeConfig(VALID)).toEqual({
      apiUrl: 'https://api.example.test',
      posthogHost: 'https://eu.posthog.example.test',
      mediaOrigin: undefined,
      suiteHubApiUrl: undefined,
      imprintUrl: 'https://example.test/imprint',
      privacyPolicyUrl: undefined,
      termsUrl: undefined,
      accessibilityUrl: undefined,
{% if context.auth_oidc %}      oidcIssuer: 'https://login.example.test/realms/product',
      oidcClientId: undefined,
      oidcAudience: undefined,
      oidcResource: undefined,
      oidcScopes: undefined,
      oidcOfflineAccess: false,
{% elif context.auth_clerk %}      clerkPublishableKey: 'pk_test_example',
      localOidcIssuer: undefined,
{% elif context.auth_workos %}      workosClientId: 'client_123',
      localOidcIssuer: undefined,
{% endif %}    });
  });

  it.each([
    ['an array', []],
    ['a config without apiUrl', { ...VALID, apiUrl: undefined }],
    ['a relative apiUrl', { ...VALID, apiUrl: '/api' }],
    ['a javascript: URL', { ...VALID, mediaOrigin: 'javascript:alert(1)' }],
    ['an empty optional value', { ...VALID, suiteHubApiUrl: '' }],
{% if context.auth_oidc %}    ['a config without oidcIssuer', { ...VALID, oidcIssuer: undefined }],
    ['a string offline flag', { ...VALID, oidcOfflineAccess: 'false' }],
{% endif %}  ])('rejects %s', (_label, value) => {
    expect(() => parseRuntimeConfig(value)).toThrow(RuntimeConfigError);
  });
{% if context.auth_enabled and not context.auth_oidc %}
  const localIssuer = 'https://id.lab.example.test/realms/lab';

  it.each(['local', 'testing'])('accepts a local issuer in the %s environment', (environment) => {
    expect(
      parseRuntimeConfig({ apiUrl: VALID.apiUrl, environment, localOidcIssuer: localIssuer }),
    ).toMatchObject({
      localOidcIssuer: localIssuer,
    });
  });

  it.each(['production', 'staging', 'Testing', '', undefined])(
    'refuses a local issuer in environment %j',
    (environment) => {
      expect(() =>
        parseRuntimeConfig({ ...VALID, environment, localOidcIssuer: localIssuer }),
      ).toThrow('localOidcIssuer needs a local or testing environment');
    },
  );
{% endif %}});

describe('loadRuntimeConfig', () => {
  it('fetches the config without caches or credentials', async () => {
    const fetch = vi.fn(() => Promise.resolve(jsonResponse(JSON.stringify(VALID))));

    await expect(loadRuntimeConfig(fetch)).resolves.toMatchObject({
      apiUrl: 'https://api.example.test',
    });
    expect(fetch).toHaveBeenCalledWith('/runtime-config.json', {
      cache: 'no-store',
      credentials: 'omit',
    });
  });

  it('fails on a missing config', async () => {
    await expect(loadRuntimeConfig(() => Promise.resolve(jsonResponse('', 404)))).rejects.toThrow(
      '/runtime-config.json answered 404',
    );
  });

  it('fails on a body that is not JSON', async () => {
    await expect(
      loadRuntimeConfig(() => Promise.resolve(jsonResponse('<!doctype html>'))),
    ).rejects.toThrow('/runtime-config.json is not JSON');
  });
});

describe('runtimeConfig', () => {
  it('throws when a module reads it before main.tsx stored it', async () => {
    vi.doUnmock('./runtime-config');
    vi.resetModules();
    const fresh = await import('./runtime-config');

    expect(() => fresh.runtimeConfig()).toThrow('the runtime config was read before it loaded');
    fresh.setRuntimeConfig(parseRuntimeConfig(VALID));
    expect(fresh.runtimeConfig().apiUrl).toBe('https://api.example.test');
  });
});
