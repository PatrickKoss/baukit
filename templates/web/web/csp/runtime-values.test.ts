import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

import { afterEach, describe, expect, it, vi } from 'vitest';

import {
  parseRuntimeValueSpecs,
  policySlotValues,
  readRuntimeValueSpecs,
  runtimeConfigBody,
  runtimeValues,
} from './runtime-values.ts';
import { runtimeConfigMiddleware, securityHeadersMiddleware } from './vite-plugin.ts';

const SPEC = `# comment
API_URL url required apiUrl
OIDC_OFFLINE_ACCESS bool optional oidcOfflineAccess

CLERK_PUBLISHABLE_KEY clerk-key optional clerkPublishableKey
WORKOS_CLIENT_ID pattern:client_[A-Za-z0-9]+ optional workosClientId
`;

const directories: string[] = [];

afterEach(async () => {
  await Promise.all(directories.splice(0).map((directory) => rm(directory, { recursive: true })));
});

describe('runtime value list', () => {
  it('parses names, kinds, requirement and JSON keys', () => {
    expect(parseRuntimeValueSpecs(SPEC)).toEqual([
      { name: 'API_URL', kind: 'url', required: true, key: 'apiUrl' },
      { name: 'OIDC_OFFLINE_ACCESS', kind: 'bool', required: false, key: 'oidcOfflineAccess' },
      {
        name: 'CLERK_PUBLISHABLE_KEY',
        kind: 'clerk-key',
        required: false,
        key: 'clerkPublishableKey',
      },
      {
        name: 'WORKOS_CLIENT_ID',
        kind: 'pattern:client_[A-Za-z0-9]+',
        required: false,
        key: 'workosClientId',
      },
    ]);
  });

  it('parses a value that another one replaces', () => {
    const specs = parseRuntimeValueSpecs(
      'LOCAL_URL url optional localUrl\nVENDOR_ID pattern:[a-z]+ required-unless:LOCAL_URL vendorId\n',
    );

    expect(specs[1]).toEqual({
      name: 'VENDOR_ID',
      kind: 'pattern:[a-z]+',
      required: false,
      requiredUnless: 'LOCAL_URL',
      key: 'vendorId',
    });
  });

  it.each([
    ['api_url url required apiUrl', 'not upper snake case'],
    ['API_URL link required apiUrl', 'unknown kind link'],
    ['API_URL url maybe apiUrl', 'must be required, optional or required-unless:<NAME>'],
    ['API_URL url required-unless: apiUrl', 'must be required, optional or required-unless:<NAME>'],
    ['API_URL url required-unless:OTHER apiUrl', 'must list OTHER on an earlier line'],
    ['API_URL url required api-url', 'invalid JSON key'],
    ['API_URL url required apiUrl extra', 'extra columns'],
    ['API_URL url required apiUrl\nAPI_URL url optional apiUrl', 'listed twice'],
  ])('rejects %j', (line, message) => {
    expect(() => parseRuntimeValueSpecs(line)).toThrow(message);
  });

  it('reads product values after the template list', async () => {
    const root = await mkdtemp(join(tmpdir(), 'runtime-values-'));
    directories.push(root);
    await mkdir(join(root, 'nginx/product.d'), { recursive: true });
    await writeFile(join(root, 'nginx/runtime-values.conf'), 'API_URL url required apiUrl\n');
    await writeFile(join(root, 'nginx/product.d/maps.values'), 'MAPS_URL url optional mapsUrl\n');
    await writeFile(join(root, 'nginx/product.d/routes.conf'), 'location /x { return 404; }\n');

    await expect(readRuntimeValueSpecs(root)).resolves.toEqual([
      { name: 'API_URL', kind: 'url', required: true, key: 'apiUrl' },
      { name: 'MAPS_URL', kind: 'url', required: false, key: 'mapsUrl' },
    ]);
  });

  it('reads the template list alone when product.d is missing', async () => {
    const root = await mkdtemp(join(tmpdir(), 'runtime-values-'));
    directories.push(root);
    await mkdir(join(root, 'nginx'));
    await writeFile(join(root, 'nginx/runtime-values.conf'), 'API_URL url required apiUrl\n');

    await expect(readRuntimeValueSpecs(root)).resolves.toHaveLength(1);
  });
});

describe('local runtime values', () => {
  const specs = parseRuntimeValueSpecs(SPEC);

  it('prefers BAUKIT_WEB_ over VITE_ over the default and treats blank as unset', () => {
    expect(
      runtimeValues(
        specs,
        {
          BAUKIT_WEB_API_URL: 'https://api.example.test',
          VITE_API_URL: 'https://old.example.test',
          BAUKIT_WEB_OIDC_OFFLINE_ACCESS: ' ',
          VITE_OIDC_OFFLINE_ACCESS: 'false',
        },
        { API_URL: 'http://localhost:1', WORKOS_CLIENT_ID: 'client_default' },
      ),
    ).toEqual({
      API_URL: 'https://api.example.test',
      OIDC_OFFLINE_ACCESS: 'false',
      CLERK_PUBLISHABLE_KEY: undefined,
      WORKOS_CLIENT_ID: 'client_default',
    });
  });

  it('writes set values under their JSON keys and booleans as booleans', () => {
    expect(
      runtimeConfigBody(specs, {
        API_URL: 'https://api.example.test/v1',
        OIDC_OFFLINE_ACCESS: 'false',
      }),
    ).toEqual({ apiUrl: 'https://api.example.test/v1', oidcOfflineAccess: false });
  });

  it('rejects a boolean that is not true or false', () => {
    expect(() => runtimeConfigBody(specs, { OIDC_OFFLINE_ACCESS: 'yes' })).toThrow(
      'BAUKIT_WEB_OIDC_OFFLINE_ACCESS must be true or false',
    );
  });

  it('fills policy slots with URL origins and the Clerk frontend API', () => {
    expect(
      policySlotValues(specs, {
        API_URL: 'https://api.example.test/v1',
        CLERK_PUBLISHABLE_KEY: `pk_test_${btoa('clerk.example.test$')}`,
        WORKOS_CLIENT_ID: 'client_1',
      }),
    ).toEqual({
      API_URL: 'https://api.example.test',
      OIDC_OFFLINE_ACCESS: undefined,
      CLERK_PUBLISHABLE_KEY: 'https://clerk.example.test',
      WORKOS_CLIENT_ID: undefined,
    });
  });
});

describe('runtime config middleware', () => {
  function serve(url: string): {
    next: ReturnType<typeof vi.fn>;
    headers: Map<string, string>;
    body: unknown;
  } {
    const headers = new Map<string, string>();
    let body: unknown;
    const response = {
      setHeader: (name: string, value: string) => headers.set(name, value),
      end: (chunk: string) => {
        body = chunk;
      },
    };
    const next = vi.fn();
    runtimeConfigMiddleware('{"apiUrl":"https://api.example.test"}\n')({ url }, response, next);
    return { next, headers, body };
  }

  it('serves the body with no-store', () => {
    const { next, headers, body } = serve('/runtime-config.json?x=1');

    expect(next).not.toHaveBeenCalled();
    expect(headers.get('Cache-Control')).toBe('no-store');
    expect(headers.get('Content-Type')).toBe('application/json');
    expect(body).toBe('{"apiUrl":"https://api.example.test"}\n');
  });

  it('passes every other path on', () => {
    const { next, body } = serve('/runtime-config.json.map');

    expect(next).toHaveBeenCalledOnce();
    expect(body).toBeUndefined();
  });
});

describe('security headers middleware', () => {
  function openerPolicy(popupSignIn: boolean, url: string): string | undefined {
    const headers = new Map<string, string>();
    const next = vi.fn();
    securityHeadersMiddleware("default-src 'self'", popupSignIn)(
      { url },
      { setHeader: (name: string, value: string) => headers.set(name, value) },
      next,
    );
    expect(next).toHaveBeenCalledOnce();
    expect(headers.get('Content-Security-Policy')).toBe("default-src 'self'");
    expect(headers.get('X-Content-Type-Options')).toBe('nosniff');
    return headers.get('Cross-Origin-Opener-Policy');
  }

  it('isolates every page without popup sign-in', () => {
    expect(openerPolicy(false, '/')).toBe('same-origin');
    expect(openerPolicy(false, '/callback?code=x&state=y')).toBe('same-origin');
  });

  it('keeps the popup and its opener connected with popup sign-in', () => {
    expect(openerPolicy(true, '/')).toBe('same-origin-allow-popups');
    expect(openerPolicy(true, '/callback?code=x&state=y')).toBeUndefined();
    expect(openerPolicy(true, '/sign-in-popup.html')).toBeUndefined();
  });
});
