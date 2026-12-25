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
        const { client, session, changeNetwork } = await startWithout(network, storage);
        assert.equal(session?.subject, 'user_1');
        await assert.rejects(client.accessToken(), { code: 'refresh_failed', retryable: true });
        changeNetwork('clerk');
        await until(() => client.session()?.accessToken !== session.accessToken, RECOVERY_LIMIT_MS);
        assert.equal(client.session()?.accessToken, await client.accessToken());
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
  signedOut: async (storage) => {
    const { session } = await startWithout('signedOut', storage);
    assert.equal(session, undefined);
    assert.equal(savedSessionKey(storage), undefined);
    assert.equal(storage.values.has(DEVICE_TOKEN_KEY), false);
  },
  signedOutLater: async (storage) => {
    const { client, session, changeNetwork } = await startWithout('offline', storage);
    assert.equal(session?.subject, 'user_1');
    const expired = [];
    client.subscribeSessionExpired((event) => expired.push(event.reason));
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
