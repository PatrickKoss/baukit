import { describe, expect, it } from 'vitest';

import {
  allowKeycloakWebOrigin,
  createKeycloakTestClient,
  createKeycloakTestUser,
  keycloakStack,
  revokeKeycloakUserSessions,
} from './keycloak-testing.js';

const STACK = keycloakStack(
  { url: 'http://localhost:8081/', realm: 'notes', webClientId: 'notes-web' },
  {},
);
const TOKEN_URL = 'http://localhost:8081/realms/master/protocol/openid-connect/token';
const ADMIN_URL = 'http://localhost:8081/admin/realms/notes';

interface RecordedRequest {
  readonly url: string;
  readonly method: string;
  readonly headers: Headers;
  readonly body: string;
}

function bodyText(body: BodyInit | null | undefined): string {
  if (typeof body === 'string') return body;
  return body instanceof URLSearchParams ? body.toString() : '';
}

function fakeKeycloak(responses: Record<string, () => Response>): {
  readonly fetch: typeof fetch;
  readonly requests: RecordedRequest[];
} {
  const requests: RecordedRequest[] = [];
  const fetcher: typeof fetch = (input, init) => {
    const method = init?.method ?? 'GET';
    const url = input instanceof Request ? input.url : input.toString();
    requests.push({ url, method, headers: new Headers(init?.headers), body: bodyText(init?.body) });
    const respond = responses[`${method} ${url}`];
    if (respond === undefined) throw new Error(`unexpected ${method} ${url}`);
    return Promise.resolve(respond());
  };
  return { fetch: fetcher, requests };
}

const adminToken = (): Response => Response.json({ access_token: 'admin-token' });

describe('keycloakStack', () => {
  it('uses the defaults and admin/admin without variables', () => {
    expect(STACK).toEqual({
      url: 'http://localhost:8081',
      realm: 'notes',
      adminUsername: 'admin',
      adminPassword: 'admin',
      webClientId: 'notes-web',
    });
  });

  it('lets E2E_KEYCLOAK_* variables override every field', () => {
    const stack = keycloakStack(
      { url: 'http://localhost:8081', realm: 'notes', webClientId: 'notes-web' },
      {
        E2E_KEYCLOAK_URL: 'https://id.example.test//',
        E2E_KEYCLOAK_REALM: 'staging',
        E2E_KEYCLOAK_ADMIN_USERNAME: 'root',
        E2E_KEYCLOAK_ADMIN_PASSWORD: 'secret',
        E2E_KEYCLOAK_WEB_CLIENT_ID: 'staging-web',
      },
    );
    expect(stack).toEqual({
      url: 'https://id.example.test',
      realm: 'staging',
      adminUsername: 'root',
      adminPassword: 'secret',
      webClientId: 'staging-web',
    });
  });
});

describe('createKeycloakTestUser', () => {
  it('creates a verified random user and returns the subject from the location', async () => {
    const keycloak = fakeKeycloak({
      [`POST ${TOKEN_URL}`]: adminToken,
      [`POST ${ADMIN_URL}/users`]: () =>
        new Response(null, {
          status: 201,
          headers: { location: `${ADMIN_URL}/users/0f4c-subject` },
        }),
    });

    const user = await createKeycloakTestUser(STACK, {}, { fetch: keycloak.fetch });

    expect(user.subject).toBe('0f4c-subject');
    expect(user.username).toMatch(/^e2e-[0-9a-f-]{36}$/u);
    expect(user.email).toBe(`${user.username}@example.test`);
    const [login, create] = keycloak.requests;
    expect(Object.fromEntries(new URLSearchParams(login?.body))).toEqual({
      client_id: 'admin-cli',
      grant_type: 'password',
      username: 'admin',
      password: 'admin',
    });
    expect(create?.headers.get('authorization')).toBe('Bearer admin-token');
    expect(JSON.parse(create?.body ?? '')).toMatchObject({
      username: user.username,
      email: user.email,
      emailVerified: true,
      enabled: true,
      credentials: [{ type: 'password', value: user.password, temporary: false }],
    });
  });

  it('keeps a caller-chosen identity', async () => {
    const keycloak = fakeKeycloak({
      [`POST ${TOKEN_URL}`]: adminToken,
      [`POST ${ADMIN_URL}/users`]: () =>
        new Response(null, { status: 201, headers: { location: `${ADMIN_URL}/users/abc` } }),
    });

    const user = await createKeycloakTestUser(
      STACK,
      { username: 'ada@example.com', email: 'ada@example.com', password: 'pw' },
      { fetch: keycloak.fetch },
    );

    expect(user).toEqual({
      username: 'ada@example.com',
      email: 'ada@example.com',
      password: 'pw',
      subject: 'abc',
    });
  });

  it('names the failing step and status without a response body', async () => {
    const refused = fakeKeycloak({
      [`POST ${TOKEN_URL}`]: () => new Response('bad credentials', { status: 401 }),
    });
    await expect(createKeycloakTestUser(STACK, {}, { fetch: refused.fetch })).rejects.toThrow(
      'Keycloak admin sign-in failed with HTTP 401.',
    );

    const conflict = fakeKeycloak({
      [`POST ${TOKEN_URL}`]: adminToken,
      [`POST ${ADMIN_URL}/users`]: () => new Response(null, { status: 409 }),
    });
    await expect(createKeycloakTestUser(STACK, {}, { fetch: conflict.fetch })).rejects.toThrow(
      'Keycloak user creation failed with HTTP 409.',
    );

    const noLocation = fakeKeycloak({
      [`POST ${TOKEN_URL}`]: adminToken,
      [`POST ${ADMIN_URL}/users`]: () => new Response(null, { status: 201 }),
    });
    await expect(createKeycloakTestUser(STACK, {}, { fetch: noLocation.fetch })).rejects.toThrow(
      'Keycloak user creation returned no user location.',
    );
  });
});

describe('createKeycloakTestClient', () => {
  const ASSISTANT = {
    clientId: 'notes-assistant',
    redirectUri: 'http://localhost:18888/callback',
    audience: 'notes-backend',
    scopes: ['notes:read', 'notes:write'],
  };
  const answer = (status: number) => () => new Response(null, { status });

  it('creates the missing scopes and a public PKCE client that has them', async () => {
    const keycloak = fakeKeycloak({
      [`POST ${TOKEN_URL}`]: adminToken,
      [`POST ${ADMIN_URL}/client-scopes`]: answer(201),
      [`POST ${ADMIN_URL}/clients`]: answer(201),
    });

    await createKeycloakTestClient(STACK, ASSISTANT, { fetch: keycloak.fetch });

    const [, read, write, client] = keycloak.requests.map(({ body }) => body);
    expect(JSON.parse(read ?? '')).toMatchObject({
      name: 'notes:read',
      attributes: { 'include.in.token.scope': 'true' },
    });
    expect(JSON.parse(write ?? '')).toMatchObject({ name: 'notes:write' });
    expect(JSON.parse(client ?? '')).toMatchObject({
      clientId: 'notes-assistant',
      publicClient: true,
      redirectUris: ['http://localhost:18888/callback'],
      attributes: { 'pkce.code.challenge.method': 'S256' },
      defaultClientScopes: ['basic', 'notes:read', 'notes:write'],
      protocolMappers: [{ config: { 'included.client.audience': 'notes-backend' } }],
    });
  });

  it('keeps what the realm already has', async () => {
    const keycloak = fakeKeycloak({
      [`POST ${TOKEN_URL}`]: adminToken,
      [`POST ${ADMIN_URL}/client-scopes`]: answer(409),
      [`POST ${ADMIN_URL}/clients`]: answer(409),
    });

    await createKeycloakTestClient(STACK, ASSISTANT, { fetch: keycloak.fetch });

    expect(keycloak.requests).toHaveLength(4);
  });

  it.each([
    [403, 201, 'Keycloak client scope creation failed with HTTP 403.'],
    [201, 400, 'Keycloak client creation failed with HTTP 400.'],
  ])('names the step that failed (scope %i, client %i)', async (scope, client, message) => {
    const keycloak = fakeKeycloak({
      [`POST ${TOKEN_URL}`]: adminToken,
      [`POST ${ADMIN_URL}/client-scopes`]: answer(scope),
      [`POST ${ADMIN_URL}/clients`]: answer(client),
    });

    await expect(
      createKeycloakTestClient(STACK, ASSISTANT, { fetch: keycloak.fetch }),
    ).rejects.toThrow(message);
  });
});

describe('revokeKeycloakUserSessions', () => {
  it('logs the user out through the admin API', async () => {
    const keycloak = fakeKeycloak({
      [`POST ${TOKEN_URL}`]: adminToken,
      [`POST ${ADMIN_URL}/users/abc/logout`]: () => new Response(null, { status: 204 }),
    });

    await revokeKeycloakUserSessions(STACK, 'abc', { fetch: keycloak.fetch });

    expect(keycloak.requests.map((request) => request.method)).toEqual(['POST', 'POST']);
  });

  it('rejects a failed revocation', async () => {
    const keycloak = fakeKeycloak({
      [`POST ${TOKEN_URL}`]: adminToken,
      [`POST ${ADMIN_URL}/users/abc/logout`]: () => new Response(null, { status: 404 }),
    });

    await expect(
      revokeKeycloakUserSessions(STACK, 'abc', { fetch: keycloak.fetch }),
    ).rejects.toThrow('Keycloak session revocation failed with HTTP 404.');
  });
});

describe('allowKeycloakWebOrigin', () => {
  const lookup = `GET ${ADMIN_URL}/clients?clientId=notes-web`;

  it('adds a missing origin and keeps the rest of the client', async () => {
    const keycloak = fakeKeycloak({
      [`POST ${TOKEN_URL}`]: adminToken,
      [lookup]: () =>
        Response.json([
          {
            id: 'client-1',
            clientId: 'notes-web',
            redirectUris: ['http://localhost:5173/*'],
            webOrigins: ['http://localhost:5173'],
          },
        ]),
      [`PUT ${ADMIN_URL}/clients/client-1`]: () => new Response(null, { status: 204 }),
    });

    await allowKeycloakWebOrigin(STACK, 'http://localhost:5183', { fetch: keycloak.fetch });

    const update = keycloak.requests.at(-1);
    expect(update?.headers.get('content-type')).toBe('application/json');
    expect(JSON.parse(update?.body ?? '')).toEqual({
      id: 'client-1',
      clientId: 'notes-web',
      redirectUris: ['http://localhost:5173/*', 'http://localhost:5183/*'],
      webOrigins: ['http://localhost:5173', 'http://localhost:5183'],
      attributes: { 'post.logout.redirect.uris': 'http://localhost:5183/*' },
    });
  });

  it('rejects a client lookup that is not a client list', async () => {
    const keycloak = fakeKeycloak({
      [`POST ${TOKEN_URL}`]: adminToken,
      [lookup]: () => Response.json([{ id: 7 }]),
    });

    await expect(
      allowKeycloakWebOrigin(STACK, 'http://localhost:5183', { fetch: keycloak.fetch }),
    ).rejects.toThrow('malformed client');
  });

  it('appends the post-logout redirect and keeps the other attributes', async () => {
    const keycloak = fakeKeycloak({
      [`POST ${TOKEN_URL}`]: adminToken,
      [lookup]: () =>
        Response.json([
          {
            id: 'client-1',
            redirectUris: ['http://localhost:5183/*'],
            webOrigins: ['http://localhost:5183'],
            attributes: {
              'pkce.code.challenge.method': 'S256',
              'post.logout.redirect.uris': 'http://localhost:5173/*',
            },
          },
        ]),
      [`PUT ${ADMIN_URL}/clients/client-1`]: () => new Response(null, { status: 204 }),
    });

    await allowKeycloakWebOrigin(STACK, 'http://localhost:5183', { fetch: keycloak.fetch });

    expect(JSON.parse(keycloak.requests.at(-1)?.body ?? '')).toMatchObject({
      redirectUris: ['http://localhost:5183/*'],
      webOrigins: ['http://localhost:5183'],
      attributes: {
        'pkce.code.challenge.method': 'S256',
        'post.logout.redirect.uris': 'http://localhost:5173/*##http://localhost:5183/*',
      },
    });
  });

  it.each([
    ['lists the origin', 'http://localhost:5173/*'],
    ['reuses the redirect URIs', 'http://localhost:5183/*##+'],
  ])('skips the update when the client already allows the origin and %s', async (_, uris) => {
    const keycloak = fakeKeycloak({
      [`POST ${TOKEN_URL}`]: adminToken,
      [lookup]: () =>
        Response.json([
          {
            id: 'client-1',
            redirectUris: ['http://localhost:5173/*'],
            webOrigins: ['http://localhost:5173'],
            attributes: { 'post.logout.redirect.uris': uris },
          },
        ]),
    });

    await allowKeycloakWebOrigin(STACK, 'http://localhost:5173', { fetch: keycloak.fetch });

    expect(keycloak.requests).toHaveLength(2);
  });

  it('updates a client that allows the origin everywhere but after logout', async () => {
    const keycloak = fakeKeycloak({
      [`POST ${TOKEN_URL}`]: adminToken,
      [lookup]: () =>
        Response.json([
          {
            id: 'client-1',
            redirectUris: ['http://localhost:5173/*'],
            webOrigins: ['http://localhost:5173'],
          },
        ]),
      [`PUT ${ADMIN_URL}/clients/client-1`]: () => new Response(null, { status: 204 }),
    });

    await allowKeycloakWebOrigin(STACK, 'http://localhost:5173', { fetch: keycloak.fetch });

    expect(JSON.parse(keycloak.requests.at(-1)?.body ?? '')).toEqual({
      id: 'client-1',
      redirectUris: ['http://localhost:5173/*'],
      webOrigins: ['http://localhost:5173'],
      attributes: { 'post.logout.redirect.uris': 'http://localhost:5173/*' },
    });
  });

  it('rejects a failed client update', async () => {
    const keycloak = fakeKeycloak({
      [`POST ${TOKEN_URL}`]: adminToken,
      [lookup]: () => Response.json([{ id: 'client-1' }]),
      [`PUT ${ADMIN_URL}/clients/client-1`]: () => new Response(null, { status: 403 }),
    });

    await expect(
      allowKeycloakWebOrigin(STACK, 'http://localhost:5173', { fetch: keycloak.fetch }),
    ).rejects.toThrow('Keycloak client update failed with HTTP 403.');
  });

  it('rejects a realm without the web client', async () => {
    const keycloak = fakeKeycloak({
      [`POST ${TOKEN_URL}`]: adminToken,
      [lookup]: () => Response.json([]),
    });

    await expect(
      allowKeycloakWebOrigin(STACK, 'http://localhost:5173', { fetch: keycloak.fetch }),
    ).rejects.toThrow('Keycloak realm notes has no notes-web client.');
  });
});
