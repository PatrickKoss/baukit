import assert from 'node:assert/strict';
import { fork } from 'node:child_process';
import process from 'node:process';
import { test } from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

import { START_WAIT_MS } from '../dist/provider-deadline.js';
import {
  DEVICE_TOKEN_KEY,
  memoryStorage,
  savedSessionKey,
  startApp,
  until,
} from './clerk-sdk-app.mjs';

const START_LIMIT_MS = START_WAIT_MS + 1_000;
const RECOVERY_LIMIT_MS = 40_000;
/** The SDK asks four times per load. */
const REQUESTS_OF_TWO_LOADS = 8;
/** Without network the SDK repeats its first requests for about 35 s. */
const OFFLINE_LOAD_LIMIT_MS = 90_000;

async function signedInBefore(storage) {
  const { client } = await startApp({ network: 'clerk', storage });
  const session = await client.initialize();
  assert.equal(session?.subject, 'user_1');
  await until(() => savedSessionKey(storage) !== undefined, 1_000);
}

/**
 * Races the start against a timer of the same process. Node fires timers in the order in which they
 * are due, so a slow machine delays both and never lets the limit win over a start that keeps to it.
 */
async function startWithout(network, storage) {
  const app = await startApp({ network, storage });
  const session = await Promise.race([
    app.client.initialize(),
    delay(START_LIMIT_MS).then(() =>
      assert.fail(`The start still waits for the network after ${START_LIMIT_MS} ms.`),
    ),
  ]);
  return { ...app, session };
}

function expiries(client) {
  const reasons = [];
  client.subscribeSessionExpired(({ reason }) => reasons.push(reason));
  return reasons;
}

/** The person stays signed in and gets a new token of Clerk. */
async function recovers({ client, session, changeNetwork, failures }, network = 'clerk') {
  const expired = expiries(client);
  changeNetwork(network);
  await until(() => client.session()?.accessToken !== session.accessToken, RECOVERY_LIMIT_MS);
  assert.deepEqual(expired, []);
  const token = await client.accessToken();
  assert.deepEqual(failures, []);
  assert.equal(typeof token, 'string');
  assert.equal(client.session()?.accessToken, token);
}

/** The SDK repeats its requests first and then counts as loaded with an empty client. */
async function startOffline(storage) {
  const app = await startWithout('deviceOffline', storage);
  assert.equal(app.session?.subject, 'user_1');
  await until(app.isSdkLoaded, OFFLINE_LOAD_LIMIT_MS);
  return app;
}

/** Each runs in a process of its own, because the SDK is one object per process. */
const STARTS = {
  ...Object.fromEntries(
    [
      'offline',
      'loginPage',
      'blocked',
      'emptyAnswer',
      'clientHangs',
      'clientOffline',
      'clientFails',
      'clientLoginPage',
      'clientEmptyAnswer',
      'clientNoContent',
    ].map((network) => [
      network,
      async (storage) => {
        const app = await startWithout(network, storage);
        assert.equal(app.session?.subject, 'user_1');
        await assert.rejects(app.client.accessToken(), { code: 'refresh_failed', retryable: true });
        await recovers(app);
      },
    ]),
  ),
  ...Object.fromEntries(
    ['noClient', 'noSession'].map((network) => [
      network,
      async (storage) => {
        const { client, session } = await startWithout(network, storage);
        assert.equal(session, undefined);
        assert.equal(await client.accessToken(), undefined);
        assert.equal(savedSessionKey(storage), undefined);
      },
    ]),
  ),
  offlineForLong: async (storage) => {
    const app = await startWithout('offline', storage);
    const asked = () => app.requests.filter((path) => path.endsWith('/environment')).length;
    await until(() => asked() > REQUESTS_OF_TWO_LOADS, OFFLINE_LOAD_LIMIT_MS);
    await recovers(app);
  },
  deviceOffline: async (storage) => recovers(await startOffline(storage)),
  pendingSession: async (storage) => {
    const app = await startOffline(storage);
    const expired = expiries(app.client);
    app.changeNetwork('pendingSession');
    await until(() => app.requests.some((path) => path.endsWith('/touch')), RECOVERY_LIMIT_MS);
    assert.deepEqual(expired, []);
    assert.equal(app.client.session()?.accessToken, app.session.accessToken);
    await assert.rejects(app.client.accessToken(), { code: 'refresh_failed', retryable: true });
  },
  activationRefused: async (storage) => recovers(await startOffline(storage), 'activationRefused'),
  activationFails: async (storage) => {
    const app = await startOffline(storage);
    const expired = expiries(app.client);
    app.changeNetwork('activationFails');
    const activations = () => app.requests.filter((path) => path.endsWith('/touch')).length;
    await until(() => activations() >= 2, RECOVERY_LIMIT_MS);
    assert.deepEqual(expired, []);
    assert.equal(app.client.session()?.accessToken, app.session.accessToken);
    await recovers(app);
  },
  sessionEndedLater: async (storage) => {
    const { client, changeNetwork } = await startOffline(storage);
    const expired = expiries(client);
    changeNetwork('noSession');
    await until(() => client.session() === undefined, RECOVERY_LIMIT_MS);
    assert.deepEqual(expired, ['refresh_rejected']);
    assert.equal(savedSessionKey(storage), undefined);
  },
  signedOut: async (storage) => {
    const { session, failures } = await startWithout('signedOut', storage);
    assert.deepEqual(failures, []);
    assert.equal(session, undefined);
    assert.equal(savedSessionKey(storage), undefined);
    assert.equal(storage.values.has(DEVICE_TOKEN_KEY), false);
  },
  signedOutLater: async (storage) => {
    const { client, session, changeNetwork } = await startWithout('offline', storage);
    assert.equal(session?.subject, 'user_1');
    const expired = expiries(client);
    changeNetwork('signedOut');
    await until(() => client.session() === undefined, RECOVERY_LIMIT_MS);
    assert.deepEqual(expired, ['refresh_rejected']);
    assert.equal(savedSessionKey(storage), undefined);
  },
};

const scenarios = { ...STARTS, online: signedInBefore };

function runScenario(name, stored) {
  return new Promise((resolve, reject) => {
    const child = fork(fileURLToPath(import.meta.url), [], {
      env: { ...process.env, CLERK_SCENARIO: name, NODE_TEST_CONTEXT: '' },
    });
    let result;
    child.on('message', (message) => {
      result = message;
    });
    child.on('exit', () => {
      if (result?.stored !== undefined) resolve(result.stored);
      else reject(new Error(`${name}: ${result?.error ?? 'the process ended early'}`));
    });
    child.send(stored);
  });
}

const scenario = process.env.CLERK_SCENARIO;
if (scenario !== undefined) {
  process.once('message', async (stored) => {
    const storage = memoryStorage();
    for (const [key, value] of stored) storage.values.set(key, value);
    const message = await scenarios[scenario](storage).then(
      () => ({ stored: [...storage.values] }),
      (cause) => ({ error: String(cause?.stack ?? cause) }),
    );
    process.send(message, () => process.exit());
  });
} else {
  test('a start with the real Clerk SDK', { concurrency: true }, async (context) => {
    const stored = await runScenario('online', []);
    await Promise.all(
      Object.keys(STARTS).map((name) =>
        context.test(name, { concurrency: true }, () => runScenario(name, stored)),
      ),
    );
  });
}
