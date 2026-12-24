import { once } from 'node:events';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { text } from 'node:stream/consumers';

export const KEYCLOAK = required('BAUKIT_KEYCLOAK_URL');
export const MAILBOX = required('BAUKIT_MAILBOX_URL');
export const APP = 'http://localhost:4173/';
const PACKAGES = new URL('../../', import.meta.url);
export const REALM = 'baukit-second-tab';
export const CLIENT_ID = 'baukit-second-tab';
export const REALM_URL = `${KEYCLOAK}/realms/${REALM}`;
export const STEP_TIMEOUT_MS = 60_000;

/** Every entry of the packages that the page loads, so a new import in one of them resolves too. */
async function importsOfPackages() {
  const imports = {};
  for (const name of ['auth-web', 'api-runtime', 'async', 'type-guards']) {
    const manifest = JSON.parse(await readFile(new URL(`${name}/package.json`, PACKAGES), 'utf8'));
    for (const [entry, target] of Object.entries(manifest.exports)) {
      imports[`${manifest.name}${entry.slice(1)}`] = `/packages/${name}/${target.import.slice(2)}`;
    }
  }
  return imports;
}

const PAGE = `<!doctype html><title>App</title><body data-state="busy">
<button id="sign-in">Sign in</button><button id="register">Register</button>
<button id="sign-out">Sign out</button><button id="leave">Leave the app only</button>
<button id="switch">Sign out and register</button>
<script type="importmap">${JSON.stringify({ imports: await importsOfPackages() })}</script>
<script type="module">
import { BrowserSessionClient } from '@baukit/auth-web';
const client = new BrowserSessionClient({
  issuer: ${JSON.stringify(REALM_URL)}, clientId: ${JSON.stringify(CLIENT_ID)},
  redirectUri: ${JSON.stringify(APP)}, apiBaseUrl: ${JSON.stringify(APP)},
});
const show = (state) => { document.body.dataset.state = state; };
if (client.opensRegistration()) show('opening');
const press = (id, action) => { document.getElementById(id).onclick = () => {
  action().catch((cause) => { show('failed:' + (cause.code ?? cause.message)); });
}; };
press('sign-in', () => client.login());
press('register', () => client.login({ entry: 'register' }));
press('sign-out', () => client.logout());
press('leave', async () => { await client.logout({ endIdpSession: false }); show('signed-out'); });
press('switch', () => client.logout({ endIdpSession: 'always', thenLogin: { entry: 'register' } }));
try {
  show((await client.handleCallback()) || (await client.restore()) ? 'signed-in' : 'sign-in');
} catch (cause) {
  show((await client.restore()) ? 'signed-in' : 'refused:' + (cause.reason ?? cause.code));
}
</script>`;

function required(name) {
  const value = process.env[name]?.trim();
  if (!value) throw new Error(`${name} is not set.`);
  return value.replace(/\/$/u, '');
}

export function assert(condition, message) {
  if (!condition) throw new Error(message);
}

export async function json(response, what) {
  assert(response.ok, `${what} answered ${String(response.status)}.`);
  return response.json();
}

export const form = (values) => ({ method: 'POST', body: new URLSearchParams(values) });

/** The app, its packages and its `/auth/session` backend, which redeems the codes at Keycloak. */
export async function openBrowser(browser) {
  const context = await browser.newContext();
  context.setDefaultTimeout(STEP_TIMEOUT_MS);
  const stack = { context, session: undefined, exchanges: 0, holdDocument: undefined };
  stack.visits = [];
  context.on('request', (request) => {
    if (!request.isNavigationRequest()) return;
    const tab = context.pages().indexOf(request.frame().page());
    stack.visits.push(`tab ${String(tab)} ${request.method()} ${request.url()}`);
  });
  context.on('weberror', (error) => {
    stack.visits.push(`page error: ${String(error.error())}`);
  });
  stack.server = createServer((request, response) => {
    answer(stack, request).then(
      ({ status = 200, type = 'application/json', body = '' }) => {
        response.writeHead(status, { 'content-type': type }).end(body);
      },
      (cause) => {
        response.writeHead(500).end(String(cause));
      },
    );
  });
  stack.server.listen(Number(new URL(APP).port), 'localhost');
  await once(stack.server, 'listening');
  return stack;
}

export async function closeBrowser({ context, server }) {
  await context.close();
  server.closeAllConnections();
  server.close();
  await once(server, 'close');
}

async function answer(stack, request) {
  const url = new URL(request.url, APP);
  if (url.pathname.startsWith('/packages/')) {
    const file = new URL(url.pathname.slice('/packages/'.length), PACKAGES);
    return { type: 'text/javascript', body: await readFile(file) };
  }
  if (url.pathname.startsWith('/auth/session/')) {
    const { status, json: value } = await answerSession(stack, url.pathname, request);
    return { status, body: value === undefined ? '' : JSON.stringify(value) };
  }
  if (url.pathname !== '/') return { status: 404 };
  await stack.holdDocument?.(url);
  return { type: 'text/html', body: PAGE };
}

async function answerSession(stack, path, request) {
  const redeem = async (values) => {
    const response = await fetch(
      `${REALM_URL}/protocol/openid-connect/token`,
      form({ client_id: CLIENT_ID, ...values }),
    );
    if (!response.ok) return { status: 401, json: { code: 'unauthorized' } };
    const tokens = await response.json();
    const claims = JSON.parse(Buffer.from(tokens.id_token.split('.')[1], 'base64url').toString());
    stack.session = { refresh: tokens.refresh_token, hint: tokens.id_token, subject: claims.sub };
    return {
      json: {
        accessToken: tokens.access_token,
        expiresAt: Date.now() + tokens.expires_in * 1000,
        subject: claims.sub,
      },
    };
  };
  if (path.endsWith('/exchange')) {
    stack.exchanges += 1;
    const { code, codeVerifier, redirectUri } = JSON.parse(await text(request));
    return redeem({
      grant_type: 'authorization_code',
      code,
      code_verifier: codeVerifier,
      redirect_uri: redirectUri,
    });
  }
  if (path.endsWith('/refresh')) {
    return stack.session === undefined
      ? { status: 401, json: { code: 'unauthorized' } }
      : redeem({ grant_type: 'refresh_token', refresh_token: stack.session.refresh });
  }
  const ended = stack.session;
  stack.session = undefined;
  if (ended === undefined) return { status: 204 };
  const endSessionUrl = `${REALM_URL}/protocol/openid-connect/logout?${new URLSearchParams({
    id_token_hint: ended.hint,
    post_logout_redirect_uri: APP,
  }).toString()}`;
  return { json: { endSessionUrl } };
}
