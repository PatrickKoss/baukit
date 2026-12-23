import { execFile, spawnSync } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { rmSync } from 'node:fs';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { promisify } from 'node:util';

import { chromium } from '@playwright/test';

import { DeviceFlowClient } from '../dist/index.js';
import { keycloakStack, signInWithKeycloak } from '../dist/keycloak-testing.js';

const KEYCLOAK_IMAGE =
  'quay.io/keycloak/keycloak:26.8.4@sha256:2fb894a2f22d48cecaf538fa7c552e6cbd8958dbd4f39f5c2718fbdf37778b17';
const REALM = 'baukit-auth-node-conformance';
const CLIENT_ID = 'baukit-auth-node-conformance';
const USERNAME = 'conformance-user';
const PASSWORD = 'conformance-password';
const CHROMIUM_LAUNCH_ARGS = [
  '--disable-dev-shm-usage',
  '--disable-gpu',
  '--disable-background-networking',
  '--disable-background-timer-throttling',
  '--disable-renderer-backgrounding',
  '--disable-component-update',
  '--disable-extensions',
  '--disable-sync',
  '--metrics-recording-only',
  '--no-first-run',
  '--js-flags=--max-old-space-size=512',
];
const run = promisify(execFile);
const externalBaseUrl = process.env['BAUKIT_KEYCLOAK_URL']?.trim().replace(/\/$/u, '');
const adminUsername = process.env['BAUKIT_KEYCLOAK_ADMIN'] ?? 'admin';
const adminPassword = process.env['BAUKIT_KEYCLOAK_ADMIN_PASSWORD'] ?? 'admin';
const ownsContainer = externalBaseUrl === undefined || externalBaseUrl === '';
const containerName = `baukit-auth-node-keycloak-${String(process.pid)}-${randomBytes(4).toString('hex')}`;
const temporaryDirectory = await mkdtemp(join(tmpdir(), 'baukit-auth-node-keycloak-'));
let browser;
let activeBaseUrl;
let adminAccessToken;

function finalizeSignalExit(status) {
  if (ownsContainer) {
    spawnSync('docker', ['rm', '--force', containerName]);
  }
  rmSync(temporaryDirectory, { recursive: true, force: true });
  process.exit(status);
}

for (const [signal, status] of [
  ['SIGINT', 130],
  ['SIGTERM', 143],
]) {
  process.once(signal, () => {
    if (browser === undefined) {
      finalizeSignalExit(status);
      return;
    }
    const activeBrowser = browser;
    browser = undefined;
    void Promise.race([
      activeBrowser.close().catch(() => undefined),
      new Promise((resolve) => setTimeout(resolve, 3_000)),
    ]).finally(() => {
      finalizeSignalExit(status);
    });
  });
}

try {
  let baseUrl;
  if (ownsContainer) {
    await run('docker', [
      'run',
      '--detach',
      '--rm',
      '--name',
      containerName,
      '--cpus',
      '2',
      '--memory',
      '1g',
      '--publish',
      '127.0.0.1::8080',
      '--env',
      `KC_BOOTSTRAP_ADMIN_USERNAME=${adminUsername}`,
      '--env',
      `KC_BOOTSTRAP_ADMIN_PASSWORD=${adminPassword}`,
      '--env',
      'JAVA_OPTS_KC_HEAP=-Xms128m -Xmx512m',
      '--env',
      'JAVA_OPTS_APPEND=-XX:ActiveProcessorCount=2',
      KEYCLOAK_IMAGE,
      'start-dev',
    ]);
    const { stdout } = await run('docker', ['port', containerName, '8080/tcp']);
    baseUrl = `http://${stdout.trim()}`;
  } else {
    baseUrl = externalBaseUrl;
  }
  activeBaseUrl = baseUrl;
  await waitUntilReady(baseUrl);
  adminAccessToken = await configureRealm(baseUrl);

  browser = await chromium.launch({ headless: true, args: CHROMIUM_LAUNCH_ARGS });
  const page = await browser.newPage();
  const statuses = [];
  const auth = new DeviceFlowClient({
    issuer: `${baseUrl}/realms/${REALM}`,
    clientId: CLIENT_ID,
    scopes: ['openid', 'profile', 'offline_access'],
    cache: {
      namespace: 'baukit-auth-node-keycloak',
      path: join(temporaryDirectory, 'tokens.json'),
    },
    endpointPolicy: { allowLoopbackHttp: true },
    requestTimeoutMs: 10_000,
    loginTimeoutMs: 120_000,
    refreshLeewaySeconds: 0,
  });

  const loggedIn = await auth.login({
    presentation: {
      showVerification: async ({ verificationUriComplete }) => {
        if (verificationUriComplete === undefined) {
          throw new Error('Keycloak did not return verification_uri_complete.');
        }
        await approveInBrowser(page, verificationUriComplete);
      },
      showStatus: (status) => {
        statuses.push(status);
      },
    },
  });
  assert(loggedIn.accessToken.length > 0, 'Login did not return an access token.');
  assert(loggedIn.refreshToken !== undefined, 'Login did not return a refresh token.');
  assert(statuses.includes('authorized'), 'Login did not reach the authorized state.');
  await checkLoginForms(page, baseUrl);

  const refreshed = await auth.accessToken({ forceRefresh: true });
  assert(refreshed.length > 0, 'Refresh did not return an access token.');
  assert(await auth.logout(), 'Logout did not remove the cached profile.');
  const targetLabel = ownsContainer ? KEYCLOAK_IMAGE : baseUrl;
  process.stdout.write(`Keycloak ${targetLabel} device-flow conformance passed.\n`);
} finally {
  await browser?.close();
  if (ownsContainer) {
    await run('docker', ['rm', '--force', containerName]).catch((error) => {
      if (
        !(error instanceof Error) ||
        !error.message.includes(`No such container: ${containerName}`)
      ) {
        throw error;
      }
    });
  } else if (activeBaseUrl !== undefined && adminAccessToken !== undefined) {
    await fetch(`${activeBaseUrl}/admin/realms/${encodeURIComponent(REALM)}`, {
      method: 'DELETE',
      headers: { authorization: `Bearer ${adminAccessToken}` },
    }).catch(() => undefined);
  }
  await rm(temporaryDirectory, { recursive: true, force: true });
}

async function waitUntilReady(baseUrl) {
  for (let attempt = 0; attempt < 60; attempt += 1) {
    try {
      const response = await fetch(`${baseUrl}/realms/master/.well-known/openid-configuration`);
      if (response.ok) return;
    } catch {
      // Startup can refuse connections until the listener is ready.
    }
    await new Promise((resolve) => setTimeout(resolve, 1_000));
  }
  throw new Error('Keycloak did not become ready within 60 seconds.');
}

async function configureRealm(baseUrl) {
  const tokenResponse = await fetch(`${baseUrl}/realms/master/protocol/openid-connect/token`, {
    method: 'POST',
    headers: { 'content-type': 'application/x-www-form-urlencoded' },
    body: new URLSearchParams({
      client_id: 'admin-cli',
      grant_type: 'password',
      username: adminUsername,
      password: adminPassword,
    }),
  });
  assert(tokenResponse.ok, 'Could not authenticate to the Keycloak admin API.');
  const tokenBody = await tokenResponse.json();
  assert(
    typeof tokenBody === 'object' &&
      tokenBody !== null &&
      'access_token' in tokenBody &&
      typeof tokenBody.access_token === 'string',
    'Keycloak admin API returned an invalid token response.',
  );
  const createResponse = await fetch(`${baseUrl}/admin/realms`, {
    method: 'POST',
    headers: {
      authorization: `Bearer ${tokenBody.access_token}`,
      'content-type': 'application/json',
    },
    body: JSON.stringify({
      realm: REALM,
      enabled: true,
      sslRequired: 'none',
      registrationAllowed: false,
      oauth2DeviceCodeLifespan: 600,
      oauth2DevicePollingInterval: 1,
      users: [
        {
          username: USERNAME,
          email: 'conformance@example.test',
          emailVerified: true,
          enabled: true,
          firstName: 'Conformance',
          lastName: 'User',
          realmRoles: ['offline_access'],
          credentials: [{ type: 'password', value: PASSWORD, temporary: false }],
        },
      ],
      clients: [
        {
          clientId: CLIENT_ID,
          name: 'Baukit auth-node conformance',
          enabled: true,
          publicClient: true,
          standardFlowEnabled: true,
          redirectUris: [`${baseUrl}/callback`],
          directAccessGrantsEnabled: false,
          protocol: 'openid-connect',
          attributes: {
            'oauth2.device.authorization.grant.enabled': 'true',
            'pkce.code.challenge.method': 'S256',
          },
        },
      ],
    }),
  });
  assert(createResponse.status === 201, 'Could not create the Keycloak conformance realm.');
  return tokenBody.access_token;
}

async function approveInBrowser(page, verificationUriComplete) {
  await page.goto(verificationUriComplete);
  await page.locator('#password').waitFor({ state: 'visible' });
  assert(await page.locator('#username').isVisible(), 'Fresh login has no username field.');
  await signInWithKeycloak(
    page,
    { username: USERNAME, password: PASSWORD },
    keycloakStack({
      url: new URL(verificationUriComplete).origin,
      realm: REALM,
      webClientId: CLIENT_ID,
    }),
    { theme: 'keycloak' },
  );
  await page.waitForLoadState('networkidle');
  const consent = page.getByRole('button', { name: 'Yes' });
  if (await consent.isVisible()) {
    await consent.click();
    await page.waitForLoadState('networkidle');
  }
  const text = await page.locator('body').innerText();
  assert(/success|connected|device/i.test(text), 'Keycloak did not confirm device approval.');
}

async function checkLoginForms(page, baseUrl) {
  await page.context().clearCookies();
  await page.route(`${baseUrl}/callback**`, (route) =>
    route.fulfill({ status: 200, body: 'Signed in.' }),
  );
  for (const usernameVisible of [true, false]) {
    const verifier = randomBytes(32).toString('base64url');
    const authorization = new URL(`${baseUrl}/realms/${REALM}/protocol/openid-connect/auth`);
    authorization.search = new URLSearchParams({
      client_id: CLIENT_ID,
      redirect_uri: `${baseUrl}/callback`,
      response_type: 'code',
      scope: 'openid',
      prompt: 'login',
      code_challenge_method: 'S256',
      code_challenge: createHash('sha256').update(verifier).digest('base64url'),
    }).toString();
    await page.goto(authorization.toString());
    await page.locator('#password').waitFor({ state: 'visible' });
    assert(
      (await page.locator('#username').isVisible()) === usernameVisible,
      usernameVisible
        ? 'Fresh login has no username field.'
        : 'SSO reauthentication has a visible username field.',
    );
    await signInWithKeycloak(
      page,
      { username: USERNAME, password: PASSWORD },
      keycloakStack({ url: baseUrl, realm: REALM, webClientId: CLIENT_ID }),
      { theme: 'keycloak' },
    );
    await page.waitForURL((url) => url.origin === baseUrl && url.pathname === '/callback');
    assert(page.url().includes('code='), 'Login did not return an authorization code.');
  }
}

function assert(condition, message) {
  if (!condition) throw new Error(message);
}
