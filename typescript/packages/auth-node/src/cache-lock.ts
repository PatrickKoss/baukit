/// <reference types="node" />

import { ignoreFailure } from '@baukit/async';
import { isRecord } from '@baukit/type-guards';

import { randomUUID } from 'node:crypto';
import { lstat, open, readFile, readdir, unlink, type FileHandle } from 'node:fs/promises';
import { basename, dirname } from 'node:path';

import { assertNoSymlink, cacheIoError, nodeError, PRIVATE_FILE_MODE } from './cache-files.js';
import { AuthNodeError } from './errors.js';

const LOCK_NUMBER = /^[1-9]\d{0,14}$/u;

export interface CacheLockSettings {
  /** The lock files append `.1`, `.2` and so on to this path. */
  readonly path: string;
  readonly now: () => number;
  readonly sleep: (milliseconds: number, signal?: AbortSignal) => Promise<void>;
  readonly timeoutMs: number;
  readonly retryMs: number;
  readonly staleMs: number;
  readonly isProcessAlive: (pid: number) => boolean;
}

interface LockFile {
  readonly path: string;
  readonly handle: FileHandle;
  readonly contents: string;
}

interface NumberedLockFile extends LockFile {
  readonly number: number;
}

/**
 * A lock between processes. The holder owns the lock file with the highest number. A number never
 * gets a second holder and the highest file stays, so a waiter that judged an older file dead cannot
 * remove the lock of its successor.
 */
export class CacheLock {
  readonly #settings: CacheLockSettings;
  readonly #file: NumberedLockFile;

  private constructor(settings: CacheLockSettings, file: NumberedLockFile) {
    this.#settings = settings;
    this.#file = file;
  }

  public static async acquire(
    settings: CacheLockSettings,
    signal?: AbortSignal,
  ): Promise<CacheLock> {
    const deadline = settings.now() + settings.timeoutMs;
    for (;;) {
      throwIfAborted(signal);
      const result = await takeNumbered(settings);
      if (result === 'again') continue;
      if (result !== 'wait') return new CacheLock(settings, result);
      if (settings.now() >= deadline) {
        throw new AuthNodeError('cache_lock_timeout', { retryable: true });
      }
      await settings.sleep(settings.retryMs, signal);
    }
  }

  /** Rejects when another process took the lock over, for example while this one was suspended. */
  public async assertHeld(): Promise<void> {
    const highest = Math.max(...(await lockNumbers(this.#settings.path)));
    const held = highest === this.#file.number && (await isUnchanged(this.#file));
    if (!held) throw new AuthNodeError('cache_lock_timeout', { retryable: true });
  }

  public async release(): Promise<void> {
    await markReleased(this.#file);
  }
}

async function takeNumbered(
  settings: CacheLockSettings,
): Promise<NumberedLockFile | 'again' | 'wait'> {
  const highest = Math.max(0, ...(await lockNumbers(settings.path)));
  if (highest > 0 && !(await isFree(`${settings.path}.${String(highest)}`, settings))) {
    return 'wait';
  }
  const number = highest + 1;
  const file = await createLock(`${settings.path}.${String(number)}`, settings);
  if (file === undefined) return 'again';
  try {
    const numbers = await lockNumbers(settings.path);
    if (numbers.some((other) => other > number)) {
      await discard(file);
      return 'again';
    }
    for (const other of numbers.filter((value) => value < number)) {
      await ignoreFailure(
        unlink(`${settings.path}.${String(other)}`),
        'only the highest number counts and the next holder tries again',
      );
    }
    return { ...file, number };
  } catch (error) {
    await markReleased(file);
    throw error;
  }
}

async function lockNumbers(path: string): Promise<number[]> {
  const prefix = `${basename(path)}.`;
  try {
    return (await readdir(dirname(path)))
      .filter((name) => name.startsWith(prefix))
      .map((name) => name.slice(prefix.length))
      .filter((suffix) => LOCK_NUMBER.test(suffix))
      .map(Number);
  } catch (error) {
    throw cacheIoError(error, 'cache_write_failed');
  }
}

async function createLock(
  path: string,
  settings: CacheLockSettings,
): Promise<LockFile | undefined> {
  const contents = JSON.stringify({
    pid: process.pid,
    createdAt: settings.now(),
    id: randomUUID(),
  });
  let handle: FileHandle | undefined;
  try {
    handle = await open(path, 'wx', PRIVATE_FILE_MODE);
    await handle.writeFile(contents);
    return { path, handle, contents };
  } catch (error) {
    if (handle !== undefined) await discard({ path, handle, contents });
    else if (nodeError(error, 'EEXIST')) return undefined;
    throw cacheIoError(error, 'cache_write_failed');
  }
}

/** Whether the holder released the lock, died, left it for too long or removed the file. */
async function isFree(path: string, settings: CacheLockSettings): Promise<boolean> {
  await assertNoSymlink(path, true);
  const metadata = await ignoreFailure(lstat(path), 'the lock may be gone');
  if (metadata === undefined) return true;
  const holder = await readFile(path, 'utf8').then(lockHolder, () => undefined);
  if (holder !== undefined && (holder.released || !settings.isProcessAlive(holder.pid))) {
    return true;
  }
  return settings.now() - (holder?.createdAt ?? metadata.mtimeMs) >= settings.staleMs;
}

async function isUnchanged(file: LockFile): Promise<boolean> {
  const contents = await ignoreFailure(readFile(file.path, 'utf8'), 'the lock may be gone');
  return contents === file.contents;
}

/** Writes over the whole file in one call, so a crash leaves either the held or the released lock. */
async function markReleased(file: LockFile): Promise<void> {
  const released = `${file.contents.slice(0, -1)},"released":true}`;
  await ignoreFailure(file.handle.write(released, 0), 'the lock is free when this process ends');
  await closeLock(file);
}

async function discard(file: LockFile): Promise<void> {
  await closeLock(file);
  await ignoreFailure(unlink(file.path), 'the lock may be gone');
}

async function closeLock(file: LockFile): Promise<void> {
  await ignoreFailure(file.handle.close(), 'the file handle is not used again');
}

interface LockHolder {
  readonly pid: number;
  readonly createdAt: number;
  readonly released: boolean;
}

function lockHolder(contents: string): LockHolder | undefined {
  try {
    const value = JSON.parse(contents) as unknown;
    if (!isRecord(value)) return undefined;
    const { pid, createdAt } = value;
    return Number.isSafeInteger(pid) && Number.isFinite(createdAt) && (pid as number) > 0
      ? {
          pid: pid as number,
          createdAt: createdAt as number,
          released: value['released'] === true,
        }
      : undefined;
  } catch {
    return undefined;
  }
}

export function processAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return !nodeError(error, 'ESRCH');
  }
}

export function throwIfAborted(signal?: AbortSignal): void {
  if (signal?.aborted === true) throw new AuthNodeError('aborted');
}
