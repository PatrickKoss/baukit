import { AsyncLocalStorage } from 'node:async_hooks';
import { basename } from 'node:path';

import fc from 'fast-check';
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';

import { NodeTokenCache } from './cache.js';

const DIRECTORY = '/cache';
const TOKENS = `${DIRECTORY}/tokens.json`;
const OLDER_LOCK = `${TOKENS}.lock`;
const LOCK_TIMEOUT_MS = 20;
const STALE_LOCK_MS = 1_000_000;

interface MemoryFile {
  readonly ino: number;
  text: string;
}

interface Pause {
  readonly beforeCall: number;
  readonly callsOfOthers: number;
}

interface FakeProcess {
  readonly pid: number;
  /** The process dies before the file system call with this number. */
  readonly diesBeforeCall?: number | undefined;
  readonly pause?: Pause | undefined;
}

type Step = (label: string) => Promise<unknown>;

const disk = vi.hoisted(() => ({
  files: new Map<string, { readonly ino: number; text: string }>(),
  nextIno: 1,
  olderLockExcludes: true,
  beforeCall: (_label: string): Promise<void> => Promise.resolve(),
}));

vi.mock('node:fs/promises', () => {
  const failure = (code: string): Error => Object.assign(new Error(code), { code });
  const existing = (path: string): MemoryFile => {
    const file = disk.files.get(path);
    if (file === undefined) throw failure('ENOENT');
    return file;
  };
  const metadata = (file: MemoryFile | undefined) => ({
    ino: file?.ino ?? 0,
    dev: 1,
    mtimeMs: 0,
    mode: 0o600,
    isFile: () => file !== undefined,
    isDirectory: () => file === undefined,
    isSymbolicLink: () => false,
  });
  const handleOf = (file: MemoryFile) => ({
    stat: async () => {
      await disk.beforeCall('fstat');
      return metadata(file);
    },
    writeFile: async (text: string) => {
      await disk.beforeCall('write');
      file.text += text;
    },
    write: async (text: string, position: number) => {
      await disk.beforeCall('overwrite');
      file.text = file.text.slice(0, position) + text + file.text.slice(position + text.length);
    },
    close: () => Promise.resolve(),
  });
  return {
    chmod: () => Promise.resolve(),
    mkdir: () => Promise.resolve(),
    rename: () => Promise.reject(failure('ENOSYS')),
    lstat: async (path: string) => {
      if (path === DIRECTORY) return metadata(undefined);
      await disk.beforeCall('lstat');
      return metadata(existing(path));
    },
    open: async (path: string) => {
      await disk.beforeCall('create');
      if (disk.files.has(path)) throw failure('EEXIST');
      const file = { ino: disk.nextIno, text: '' };
      disk.nextIno += 1;
      if (disk.olderLockExcludes || path !== OLDER_LOCK) disk.files.set(path, file);
      return handleOf(file);
    },
    readFile: async (path: string) => {
      await disk.beforeCall('read');
      return existing(path).text;
    },
    readdir: async () => {
      await disk.beforeCall('list');
      return [...disk.files.keys()].map((path) => basename(path));
    },
    unlink: async (path: string) => {
      await disk.beforeCall('unlink');
      existing(path);
      disk.files.delete(path);
    },
  };
});

const running = new AsyncLocalStorage<FakeProcess>();
const realPid = Object.getOwnPropertyDescriptor(process, 'pid');

beforeAll(() => {
  Object.defineProperty(process, 'pid', {
    configurable: true,
    get: () => running.getStore()?.pid ?? 1,
  });
});

afterAll(() => {
  if (realPid !== undefined) Object.defineProperty(process, 'pid', realPid);
});

function resetDisk(olderLockExcludes: boolean): void {
  disk.olderLockExcludes = olderLockExcludes;
  disk.files.clear();
  disk.nextIno = 1;
  disk.beforeCall = () => Promise.resolve();
}

/** Runs waiters whose file system calls the test orders, and records who holds the lock. */
class LockRun {
  readonly #alive = new Set<number>();
  readonly #holders = new Set<number>();
  readonly #calls = new Map<number, number>();
  #paused: { readonly untilCall: number; readonly resume: () => void }[] = [];
  #allCalls = 0;
  #mostHolders = 0;

  public constructor(step: Step) {
    disk.beforeCall = async (label) => {
      const current = running.getStore();
      if (current === undefined) throw new Error('A call belongs to no process.');
      const call = this.#calls.get(current.pid) ?? 0;
      this.#calls.set(current.pid, call + 1);
      this.#allCalls += 1;
      this.#resume((untilCall) => untilCall <= this.#allCalls);
      if (call === current.diesBeforeCall) this.kill(current.pid);
      if (!this.#alive.has(current.pid)) await new Promise(() => undefined);
      if (call === current.pause?.beforeCall) await this.#pause(current.pause);
      await step(`${String(current.pid)} ${label}`);
    };
  }

  public get mostHolders(): number {
    return this.#mostHolders;
  }

  /** Resolves to how the attempt ended. An attempt of a killed process never ends. */
  public start(process: FakeProcess, hold: () => Promise<unknown>): Promise<string> {
    this.#alive.add(process.pid);
    let clock = 0;
    const cache = new NodeTokenCache({
      namespace: 'test',
      path: TOKENS,
      platform: 'linux',
      now: () => clock,
      sleep: (milliseconds) => {
        clock += milliseconds;
        return Promise.resolve();
      },
      lockTimeoutMs: LOCK_TIMEOUT_MS,
      lockRetryMs: 1,
      staleLockMs: STALE_LOCK_MS,
      isProcessAlive: (pid) => this.#alive.has(pid),
    });
    return running.run(process, () =>
      cache
        .withLock(async () => {
          this.#holders.add(process.pid);
          this.#mostHolders = Math.max(this.#mostHolders, this.#holders.size);
          await hold();
          this.#holders.delete(process.pid);
        })
        .then(
          () => 'held',
          (error: unknown) => String(error),
        ),
    );
  }

  public kill(pid: number): void {
    this.#alive.delete(pid);
    this.#holders.delete(pid);
  }

  /** Resolves when no process has a call left. */
  public async finish(scheduler: fc.Scheduler): Promise<void> {
    await scheduler.waitIdle();
    while (this.#paused.length > 0) {
      this.#resume(() => true);
      await scheduler.waitIdle();
    }
  }

  #pause({ callsOfOthers }: Pause): Promise<void> {
    return new Promise((resume) => {
      this.#paused.push({ untilCall: this.#allCalls + callsOfOthers, resume });
    });
  }

  #resume(due: (untilCall: number) => boolean): void {
    const ready = this.#paused.filter(({ untilCall }) => due(untilCall));
    this.#paused = this.#paused.filter(({ untilCall }) => !due(untilCall));
    for (const { resume } of ready) resume();
  }
}

const anyPause = fc.record({
  beforeCall: fc.nat({ max: 25 }),
  callsOfOthers: fc.integer({ min: 1, max: 60 }),
});
/** Long enough for two others to take and release the lock between the list and the new file. */
const pauseWithOutdatedList = fc.record({
  beforeCall: fc.integer({ min: 1, max: 4 }),
  callsOfOthers: fc.integer({ min: 10, max: 45 }),
});
const interruptions = fc.record({
  diesBeforeCall: fc.option(fc.nat({ max: 25 }), { nil: undefined, freq: 1 }),
  pause: fc.option(fc.oneof(anyPause, pauseWithOutdatedList), { nil: undefined, freq: 2 }),
});

describe('NodeTokenCache lock with several processes', () => {
  it.each([
    ['with the lock file of older versions', true],
    ['with the numbered lock files alone', false],
  ])('has one holder at a time in every order of calls, %s', async (_case, olderLockExcludes) => {
    await fc.assert(
      fc.asyncProperty(
        fc.scheduler(),
        fc.array(interruptions, { minLength: 2, maxLength: 3 }),
        async (scheduler, plans) => {
          resetDisk(olderLockExcludes);
          let ordered = false;
          const run = new LockRun((label) =>
            ordered ? scheduler.schedule(Promise.resolve(), label) : Promise.resolve(),
          );
          await new Promise<void>((held) => {
            void run.start({ pid: 100 }, () => {
              held();
              return new Promise(() => undefined);
            });
          });
          run.kill(100);
          ordered = true;

          const attempts = plans.map((plan, index) =>
            run.start({ pid: 101 + index, ...plan }, () =>
              scheduler.schedule(Promise.resolve(), `${String(101 + index)} work`),
            ),
          );
          await run.finish(scheduler);

          expect(run.mostHolders).toBeLessThanOrEqual(1);
          const uninterrupted = plans.every(
            ({ diesBeforeCall, pause }) => diesBeforeCall === undefined && pause === undefined,
          );
          if (uninterrupted) {
            expect(await Promise.all(attempts)).toEqual(attempts.map(() => 'held'));
          }
        },
      ),
      { numRuns: 2_000 },
    );
  });
});
