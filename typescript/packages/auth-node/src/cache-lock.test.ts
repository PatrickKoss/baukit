import { mkdtemp, readFile, readdir, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';

import { afterEach, describe, expect, it } from 'vitest';

import { NodeTokenCache, type CachedTokenProfile } from './index.js';

const directories: string[] = [];
const DEAD_PID = 2_147_483_646;
const STALE_MS = 60_000;

afterEach(async () => {
  await Promise.all(directories.splice(0).map((path) => rm(path, { recursive: true })));
});

async function cachePath(): Promise<string> {
  const directory = await mkdtemp(join(tmpdir(), 'baukit-auth-node-lock-'));
  directories.push(directory);
  return join(directory, 'tokens.json');
}

const PROFILE: CachedTokenProfile = {
  accessToken: 'access',
  tokenType: 'Bearer',
  issuedAt: 0,
  expiresAt: 1,
  issuer: 'https://issuer.example.test',
  clientId: 'cli',
  scopes: ['openid'],
};

function cache(path: string, now: () => number, alive = (pid: number) => pid !== DEAD_PID) {
  return new NodeTokenCache({
    namespace: 'test',
    path,
    now,
    sleep: () => Promise.resolve(),
    lockTimeoutMs: 5,
    lockRetryMs: 1,
    isProcessAlive: alive,
  });
}

describe('NodeTokenCache stale lock recovery', () => {
  it('removes a lock left by a dead process', async () => {
    const path = await cachePath();
    await writeFile(`${path}.lock`, JSON.stringify({ pid: DEAD_PID, createdAt: Date.now() }));
    await cache(path, Date.now).write('default', PROFILE);
    await expect(cache(path, Date.now).read()).resolves.toMatchObject({ accessToken: 'access' });
    await expect(stat(`${path}.lock`)).rejects.toMatchObject({ code: 'ENOENT' });
  });

  it('removes an unreadable lock once it is older than the stale age', async () => {
    const path = await cachePath();
    await writeFile(`${path}.lock`, 'garbage');
    const modified = (await stat(`${path}.lock`)).mtimeMs;
    await cache(path, () => modified + STALE_MS).write('default', PROFILE);
    await expect(readFile(path, 'utf8')).resolves.toContain('access');
  });

  it('waits for a fresh lock held by a live process', async () => {
    const path = await cachePath();
    const now = Date.now();
    await writeFile(`${path}.lock`, JSON.stringify({ pid: process.pid, createdAt: now }));
    let clock = now;
    const waiting = new NodeTokenCache({
      namespace: 'test',
      path,
      now: () => clock,
      sleep: (milliseconds) => {
        clock += milliseconds;
        return Promise.resolve();
      },
      lockTimeoutMs: 5,
      lockRetryMs: 1,
    });
    await expect(waiting.write('default', PROFILE)).rejects.toMatchObject({
      code: 'cache_lock_timeout',
    });
  });

  it('records its own pid in the lock while held', async () => {
    const path = await cachePath();
    const holder = await cache(path, Date.now).withLock(() => readFile(`${path}.lock`, 'utf8'));
    expect(JSON.parse(holder)).toMatchObject({ pid: process.pid });
  });
});

function profileOf(accessToken: string): CachedTokenProfile {
  return { ...PROFILE, accessToken };
}

function deadLock(): string {
  return JSON.stringify({ pid: DEAD_PID, createdAt: Date.now() });
}

async function lockFiles(path: string): Promise<string[]> {
  return (await readdir(dirname(path))).filter((name) => name.includes('.lock')).sort();
}

describe('NodeTokenCache numbered lock files', () => {
  it('keeps one released file, which the next holder does not wait for', async () => {
    const path = await cachePath();
    await cache(path, Date.now).write('default', PROFILE);
    await cache(path, Date.now).write('default', PROFILE);
    expect(await lockFiles(path)).toEqual(['tokens.json.lock.2']);
  });

  it('removes what processes left that died before they cleaned up', async () => {
    const path = await cachePath();
    for (const suffix of ['', '.6', '.7', '.8']) {
      await writeFile(`${path}.lock${suffix}`, deadLock());
    }
    await cache(path, Date.now).write('default', PROFILE);
    expect(await lockFiles(path)).toEqual(['tokens.json.lock.9']);
  });

  it('waits for a live holder whose number is higher than a dead one', async () => {
    const path = await cachePath();
    let clock = Date.now();
    await writeFile(`${path}.lock.9`, deadLock());
    await writeFile(`${path}.lock.10`, JSON.stringify({ pid: process.pid, createdAt: clock }));
    await expect(cache(path, () => (clock += 1)).write('default', PROFILE)).rejects.toMatchObject({
      code: 'cache_lock_timeout',
    });
    expect(await lockFiles(path)).toEqual(['tokens.json.lock.10', 'tokens.json.lock.9']);
  });

  it('frees its number when a lock of an older version makes it time out', async () => {
    const path = await cachePath();
    let clock = Date.now();
    await writeFile(`${path}.lock`, JSON.stringify({ pid: process.pid, createdAt: clock }));
    await expect(cache(path, () => (clock += 1)).write('default', PROFILE)).rejects.toMatchObject({
      code: 'cache_lock_timeout',
    });
    await rm(`${path}.lock`);
    await cache(path, () => clock).write('default', PROFILE);
    await expect(cache(path, () => clock).read()).resolves.toMatchObject({ accessToken: 'access' });
  });

  it('does not write for a holder that lost the lock while it was suspended', async () => {
    const path = await cachePath();
    let clock = Date.now();
    const suspended = cache(path, () => clock).withLock(async (transaction) => {
      clock += STALE_MS;
      await cache(path, () => clock).write('default', profileOf('successor'));
      await transaction.write('default', profileOf('suspended'));
    });
    await expect(suspended).rejects.toMatchObject({ code: 'cache_lock_timeout', retryable: true });
    await expect(cache(path, () => clock).read()).resolves.toMatchObject({
      accessToken: 'successor',
    });
    expect(await lockFiles(path)).toEqual(['tokens.json.lock.2']);
  });

  it.each(['.lock', '.lock.1'])('does not write after somebody deleted %s', async (suffix) => {
    const path = await cachePath();
    const holder = cache(path, Date.now).withLock(async (transaction) => {
      await rm(`${path}${suffix}`);
      await transaction.write('default', PROFILE);
    });
    await expect(holder).rejects.toMatchObject({ code: 'cache_lock_timeout' });
    await cache(path, Date.now).write('default', PROFILE);
    await expect(cache(path, Date.now).read()).resolves.toMatchObject({ accessToken: 'access' });
  });
});
