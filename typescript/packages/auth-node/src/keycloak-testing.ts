import { randomUUID } from 'node:crypto';

import { isRecord, isString, isStringArray } from '@baukit/type-guards';

/** Where a disposable development Keycloak runs and how to administer it. */
export interface KeycloakStack {
  readonly url: string;
  readonly realm: string;
  readonly adminUsername: string;
  readonly adminPassword: string;
  readonly webClientId: string;
}

/** The product's development defaults; `E2E_KEYCLOAK_*` variables override each one. */
export interface KeycloakStackDefaults {
  readonly url: string;
  readonly realm: string;
  readonly webClientId: string;
  /** Defaults to `admin`. */
  readonly adminUsername?: string;
  /** Defaults to `admin`. */
  readonly adminPassword?: string;
}

export interface KeycloakTestUser {
  readonly username: string;
  readonly password: string;
  readonly email: string;
  /** Keycloak user ID, which becomes the `sub` claim of the user's tokens. */
  readonly subject: string;
}

export interface KeycloakTestUserOptions {
  /** Defaults to `e2e-<uuid>`, so parallel tests never share an identity. */
  readonly username?: string;
  /** Defaults to a random password. */
  readonly password?: string;
  /** Defaults to `<username>@example.test`. */
  readonly email?: string;
}

export interface KeycloakRequestOptions {
  /** Defaults to the global `fetch`. */
  readonly fetch?: typeof fetch;
  /** Per-request timeout. Defaults to {@link DEFAULT_KEYCLOAK_REQUEST_TIMEOUT_MS}. */
  readonly timeoutMs?: number;
}

/** The part of a Playwright `Locator` that {@link signInWithKeycloak} uses. */
export interface KeycloakLoginLocator {
  waitFor(options: { state: 'visible'; timeout?: number }): Promise<unknown>;
  count(): Promise<number>;
  fill(value: string): Promise<unknown>;
  inputValue(): Promise<string>;
  click(): Promise<unknown>;
}

/** The part of a Playwright `Page` that {@link signInWithKeycloak} uses. */
export interface KeycloakLoginPage {
  waitForURL(url: (url: URL) => boolean, options?: { timeout?: number }): Promise<unknown>;
  locator(selector: string): KeycloakLoginLocator;
}

/**
 * `baukit-accessible` waits until the theme's accessibility script has set up the form.
 * `keycloak` is for a realm on a stock Keycloak login theme, which has no such script.
 */
export type KeycloakLoginTheme = 'baukit-accessible' | 'keycloak';

export interface KeycloakSignInOptions {
  /** How long to wait for the login page. Defaults to the page's own timeout. */
  readonly timeoutMs?: number;
  /** Defaults to `baukit-accessible`, the theme (or parent theme) of every generated realm. */
  readonly theme?: KeycloakLoginTheme;
}

export const DEFAULT_KEYCLOAK_REQUEST_TIMEOUT_MS = 30_000;

const HTTP_CREATED = 201;
const HTTP_CONFLICT = 409;
const DEFAULT_ADMIN = 'admin';

/** Returns the stack from `E2E_KEYCLOAK_*` variables, falling back to the defaults. */
export function keycloakStack(
  defaults: KeycloakStackDefaults,
  environment: NodeJS.ProcessEnv = process.env,
): KeycloakStack {
  const url = environment['E2E_KEYCLOAK_URL'] ?? defaults.url;
  return {
    url: url.replace(/\/+$/u, ''),
    realm: environment['E2E_KEYCLOAK_REALM'] ?? defaults.realm,
    adminUsername:
      environment['E2E_KEYCLOAK_ADMIN_USERNAME'] ?? defaults.adminUsername ?? DEFAULT_ADMIN,
    adminPassword:
      environment['E2E_KEYCLOAK_ADMIN_PASSWORD'] ?? defaults.adminPassword ?? DEFAULT_ADMIN,
    webClientId: environment['E2E_KEYCLOAK_WEB_CLIENT_ID'] ?? defaults.webClientId,
  };
}

/** Creates a verified user with a password in the stack's realm. */
export async function createKeycloakTestUser(
  stack: KeycloakStack,
  user: KeycloakTestUserOptions = {},
  options: KeycloakRequestOptions = {},
): Promise<KeycloakTestUser> {
  const username = user.username ?? `e2e-${randomUUID()}`;
  const password = user.password ?? `E2e-${randomUUID()}`;
  const email = user.email ?? `${username}@example.test`;
  const admin = await adminRequester(stack, options);
  const response = await admin('users', {
    method: 'POST',
    body: {
      username,
      email,
      emailVerified: true,
      enabled: true,
      firstName: 'E2E',
      lastName: 'User',
      credentials: [{ type: 'password', value: password, temporary: false }],
    },
  });
  if (response.status !== HTTP_CREATED) {
    throw new Error(`Keycloak user creation failed with HTTP ${String(response.status)}.`);
  }
  const subject = response.headers.get('location')?.match(/\/([^/]+)$/u)?.[1];
  if (subject === undefined) {
    throw new Error('Keycloak user creation returned no user location.');
  }
  return { username, password, email, subject: decodeURIComponent(subject) };
}

/** A public client that a person signs in to, such as an AI assistant. */
export interface KeycloakTestClient {
  readonly clientId: string;
  readonly redirectUri: string;
  /** Client whose ID the access tokens carry as audience, usually the backend's. */
  readonly audience: string;
  /** Scopes of every access token. The realm gets the ones that it lacks. */
  readonly scopes: readonly string[];
}

const SUBJECT_SCOPE = 'basic';

/**
 * Creates a public client that signs people in with an authorization code and S256 PKCE. A client or
 * scope that the realm already has stays as it is.
 */
export async function createKeycloakTestClient(
  stack: KeycloakStack,
  client: KeycloakTestClient,
  options: KeycloakRequestOptions = {},
): Promise<void> {
  const admin = await adminRequester(stack, options);
  const create = async (path: string, step: string, body: unknown): Promise<void> => {
    const { status } = await admin(path, { method: 'POST', body });
    if (status !== HTTP_CREATED && status !== HTTP_CONFLICT) {
      throw new Error(`Keycloak ${step} creation failed with HTTP ${String(status)}.`);
    }
  };
  for (const name of client.scopes) {
    await create('client-scopes', 'client scope', {
      name,
      protocol: 'openid-connect',
      attributes: { 'include.in.token.scope': 'true' },
    });
  }
  await create('clients', 'client', {
    clientId: client.clientId,
    protocol: 'openid-connect',
    publicClient: true,
    standardFlowEnabled: true,
    directAccessGrantsEnabled: false,
    redirectUris: [client.redirectUri],
    attributes: { 'pkce.code.challenge.method': 'S256' },
    defaultClientScopes: [SUBJECT_SCOPE, ...client.scopes],
    protocolMappers: [
      {
        name: 'audience',
        protocol: 'openid-connect',
        protocolMapper: 'oidc-audience-mapper',
        config: { 'included.client.audience': client.audience, 'access.token.claim': 'true' },
      },
    ],
  });
}

/** Ends every Keycloak session of the user, so the next token refresh fails. */
export async function revokeKeycloakUserSessions(
  stack: KeycloakStack,
  subject: string,
  options: KeycloakRequestOptions = {},
): Promise<void> {
  const admin = await adminRequester(stack, options);
  const response = await admin(`users/${encodeURIComponent(subject)}/logout`, { method: 'POST' });
  if (!response.ok) {
    throw new Error(`Keycloak session revocation failed with HTTP ${String(response.status)}.`);
  }
}

interface KeycloakClient {
  readonly id: string;
  readonly redirectUris?: readonly string[];
  readonly webOrigins?: readonly string[];
  readonly attributes?: Readonly<Record<string, string>>;
}

function isKeycloakClient(value: unknown): value is KeycloakClient {
  return (
    isRecord(value) &&
    isString(value['id']) &&
    (value['redirectUris'] === undefined || isStringArray(value['redirectUris'])) &&
    (value['webOrigins'] === undefined || isStringArray(value['webOrigins'])) &&
    (value['attributes'] === undefined ||
      (isRecord(value['attributes']) && Object.values(value['attributes']).every(isString)))
  );
}

function hasAccessToken(value: unknown): value is { readonly access_token: string } {
  return isRecord(value) && typeof value['access_token'] === 'string';
}

function parseFirstClient(body: unknown): KeycloakClient | undefined {
  if (!Array.isArray(body)) {
    throw new Error('Keycloak client lookup returned a non-array body.');
  }
  const first: unknown = body[0];
  if (first === undefined) {
    return undefined;
  }
  if (!isKeycloakClient(first)) {
    throw new Error('Keycloak client lookup returned a malformed client.');
  }
  return first;
}

const POST_LOGOUT_REDIRECT_URIS = 'post.logout.redirect.uris';
const POST_LOGOUT_SEPARATOR = '##';
const SAME_AS_REDIRECT_URIS = '+';

/**
 * Adds the origin to the web client's redirect URIs, web origins, and post-logout redirect URIs
 * when the client lacks it.
 */
export async function allowKeycloakWebOrigin(
  stack: KeycloakStack,
  origin: string,
  options: KeycloakRequestOptions = {},
): Promise<void> {
  const admin = await adminRequester(stack, options);
  const lookup = await admin(`clients?clientId=${encodeURIComponent(stack.webClientId)}`);
  if (!lookup.ok) {
    throw new Error(`Keycloak client lookup failed with HTTP ${String(lookup.status)}.`);
  }
  const client = parseFirstClient(await lookup.json());
  if (client === undefined) {
    throw new Error(`Keycloak realm ${stack.realm} has no ${stack.webClientId} client.`);
  }
  const redirectUri = `${origin}/*`;
  const postLogoutRedirectUris = postLogoutEntries(client);
  const logoutAllowed =
    postLogoutRedirectUris.includes(SAME_AS_REDIRECT_URIS) ||
    postLogoutRedirectUris.includes(redirectUri);
  if (
    client.redirectUris?.includes(redirectUri) === true &&
    client.webOrigins?.includes(origin) === true &&
    logoutAllowed
  ) {
    return;
  }
  const update = await admin(`clients/${encodeURIComponent(client.id)}`, {
    method: 'PUT',
    body: {
      ...client,
      redirectUris: withEntry(client.redirectUris, redirectUri),
      webOrigins: withEntry(client.webOrigins, origin),
      attributes: {
        ...client.attributes,
        [POST_LOGOUT_REDIRECT_URIS]: (logoutAllowed
          ? postLogoutRedirectUris
          : [...postLogoutRedirectUris, redirectUri]
        ).join(POST_LOGOUT_SEPARATOR),
      },
    },
  });
  if (!update.ok) {
    throw new Error(`Keycloak client update failed with HTTP ${String(update.status)}.`);
  }
}

const LOGIN_FORM_SELECTORS: Readonly<Record<KeycloakLoginTheme, string>> = {
  'baukit-accessible': '#kc-form-login[data-baukit-accessibility-initialized]',
  keycloak: '#kc-form-login',
};

/** Submits the Keycloak login or password-only reauthentication form. */
export async function signInWithKeycloak(
  loginPage: KeycloakLoginPage,
  user: Pick<KeycloakTestUser, 'username' | 'password'>,
  stack: KeycloakStack,
  options: KeycloakSignInOptions = {},
): Promise<void> {
  const origin = new URL(stack.url).origin;
  const isKeycloak = (url: URL): boolean => url.origin === origin;
  const timeout = options.timeoutMs === undefined ? {} : { timeout: options.timeoutMs };
  await loginPage.waitForURL(isKeycloak, timeout);
  const form = LOGIN_FORM_SELECTORS[options.theme ?? 'baukit-accessible'];
  await loginPage.locator(form).waitFor({ state: 'visible', ...timeout });
  await loginPage
    .locator(`${form} input[autofocus]:focus`)
    .waitFor({ state: 'visible', ...timeout });
  const username = loginPage.locator(`${form} #username`);
  if ((await username.count()) === 0) {
    await expectValue(loginPage.locator('#kc-attempted-username'), user.username, 'username');
  } else {
    await fillAndCheck(username, user.username, 'username');
  }
  await fillAndCheck(loginPage.locator(`${form} #password`), user.password, 'password');
  await loginPage.locator(`${form} #kc-login`).click();
}

async function fillAndCheck(
  field: KeycloakLoginLocator,
  value: string,
  name: string,
): Promise<void> {
  await field.fill(value);
  await expectValue(field, value, name);
}

async function expectValue(
  field: KeycloakLoginLocator,
  value: string,
  name: string,
): Promise<void> {
  if ((await field.inputValue()) !== value) {
    throw new Error(`The Keycloak ${name} field does not hold the expected value.`);
  }
}

interface AdminRequest {
  readonly method?: 'GET' | 'POST' | 'PUT';
  readonly body?: unknown;
}

type AdminRequester = (path: string, request?: AdminRequest) => Promise<Response>;

async function adminRequester(
  stack: KeycloakStack,
  options: KeycloakRequestOptions,
): Promise<AdminRequester> {
  const fetcher = options.fetch ?? fetch;
  const timeoutMs = options.timeoutMs ?? DEFAULT_KEYCLOAK_REQUEST_TIMEOUT_MS;
  const token = await adminAccessToken(stack, fetcher, timeoutMs);
  const realmUrl = `${stack.url}/admin/realms/${encodeURIComponent(stack.realm)}`;
  return (path, request = {}) =>
    fetcher(`${realmUrl}/${path}`, {
      method: request.method ?? 'GET',
      headers: {
        authorization: `Bearer ${token}`,
        ...(request.body === undefined ? {} : { 'content-type': 'application/json' }),
      },
      ...(request.body === undefined ? {} : { body: JSON.stringify(request.body) }),
      signal: AbortSignal.timeout(timeoutMs),
    });
}

async function adminAccessToken(
  stack: KeycloakStack,
  fetcher: typeof fetch,
  timeoutMs: number,
): Promise<string> {
  const response = await fetcher(`${stack.url}/realms/master/protocol/openid-connect/token`, {
    method: 'POST',
    headers: { 'content-type': 'application/x-www-form-urlencoded' },
    body: new URLSearchParams({
      client_id: 'admin-cli',
      grant_type: 'password',
      username: stack.adminUsername,
      password: stack.adminPassword,
    }),
    signal: AbortSignal.timeout(timeoutMs),
  });
  if (!response.ok) {
    throw new Error(`Keycloak admin sign-in failed with HTTP ${String(response.status)}.`);
  }
  const body: unknown = await response.json();
  if (!hasAccessToken(body)) {
    throw new Error('Keycloak admin sign-in returned no access token.');
  }
  return body.access_token;
}

function postLogoutEntries(client: KeycloakClient): string[] {
  const value = client.attributes?.[POST_LOGOUT_REDIRECT_URIS] ?? '';
  return value.split(POST_LOGOUT_SEPARATOR).filter((entry) => entry !== '');
}

function withEntry(entries: readonly string[] | undefined, entry: string): string[] {
  const current = entries ?? [];
  return current.includes(entry) ? [...current] : [...current, entry];
}
