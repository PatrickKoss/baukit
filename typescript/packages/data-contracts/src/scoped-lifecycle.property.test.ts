import { traceSinkFromEnv, type TraceSink, TraceRun } from '@baukit/trace-validation';
import fc from 'fast-check';
import { describe, expect, it } from 'vitest';

import { InMemoryScopedPersistenceRegistryStore } from './identity.js';
import { InMemoryStorePool } from './memory.js';
import { ScopedPersistenceLifecycle } from './scoped-lifecycle.js';

const subjects = ['account-a', 'account-b', 'account-c'] as const;
const digest = (value: string): Promise<string> =>
  Promise.resolve((value.at(-1) ?? 'x').charCodeAt(0).toString(16).padStart(64, '0'));

/**
 * Writes the ClientAccountSwitch trace (models/ClientAccountSwitch) when BAUKIT_TRACE_DIR is set.
 * Each line is one settled lifecycle operation. The model's server refuses an erased subject, so
 * the trace ends before the first command that names one again.
 */
class LifecycleTrace {
  private readonly erased = new Set<string>();
  private ended = false;

  public constructor(private readonly sink: TraceSink) {}

  public command(subject: string): void {
    if (this.erased.has(subject)) this.ended = true;
  }

  /** The model's server erases the subject when the signal or the erasure starts. */
  public erase(subject: string): void {
    this.command(subject);
    this.erased.add(subject);
  }

  public selected(subject: string, active: string | undefined): void {
    this.emit('Deliver', { op: 'select', subject }, { active: active ?? 'none' });
  }

  public signedOut(op: 'clear' | 'expire', active: string | undefined): void {
    this.emit('Deliver', { op, subject: 'none' }, { active: active ?? 'none' });
  }

  public respond(subject: string): void {
    this.emit('Respond', { subject }, {});
  }

  public eraseLocalDelete(subject: string): void {
    this.emit('EraseLocalDelete', { subject }, {});
  }

  public finish(): void {
    this.sink.finish();
  }

  private emit(event: string, args: Record<string, string>, state: Record<string, string>): void {
    if (this.ended) return;
    this.sink.emit({ model: 'ClientAccountSwitch', node: 'tab1', event, args, state });
  }
}

interface Real {
  readonly trace: LifecycleTrace;
  readonly lifecycle: ScopedPersistenceLifecycle<{ close(): Promise<void> }>;
  readonly pending: Promise<unknown>[];
  openHandles: number;
  maxOpenHandles: number;
  readonly erased: string[];
  /** Subjects with data on the device. */
  readonly stored: Set<string>;
  readonly leftBehind: string[];
  readonly allowedErasures: Set<string>;
  lastRequested: string | undefined;
  failures: boolean[];
}

type Model = object;

function setup(scheduler: fc.Scheduler, failures: boolean[], trace: LifecycleTrace): Real {
  const pool = new InMemoryStorePool<{ id: string }>();
  const real: Real = {
    trace,
    pending: [],
    openHandles: 0,
    maxOpenHandles: 0,
    erased: [],
    stored: new Set(),
    leftBehind: [],
    allowedErasures: new Set(),
    lastRequested: undefined,
    failures,
    lifecycle: undefined as never,
  };
  const step = async (label: string): Promise<void> => {
    await scheduler.schedule(Promise.resolve(label));
    if (real.failures.shift() === true) throw new Error(`${label} failed`);
  };
  Object.assign(real, {
    lifecycle: new ScopedPersistenceLifecycle({
      namespace: 'property',
      registry: new InMemoryScopedPersistenceRegistryStore(),
      digest,
      open: async ({ subject, storeName }) => {
        await step('open');
        real.stored.add(subject);
        pool.open(storeName);
        real.openHandles += 1;
        real.maxOpenHandles = Math.max(real.maxOpenHandles, real.openHandles);
        return {
          close: async () => {
            real.openHandles -= 1;
            await step('close');
          },
        };
      },
      erase: async ({ subject }) => {
        await step('erase');
        real.erased.push(subject);
        real.stored.delete(subject);
      },
      resetUserScopedState: () => undefined,
    }),
  });
  return real;
}

const track = <T>(
  real: Real,
  operation: Promise<T>,
  settled: (result: T | undefined) => void = () => undefined,
): void => {
  real.pending.push(
    operation.then(settled, () => {
      settled(undefined);
    }),
  );
};

/** Runs `start` and reports whether it began a transition rather than returning a no-op. */
const transition = <T>(real: Real, start: () => Promise<T>): [Promise<T>, boolean] => {
  const before = real.lifecycle.transitionRevision;
  const operation = start();
  return [operation, real.lifecycle.transitionRevision !== before];
};

class Select implements fc.AsyncCommand<Model, Real> {
  public constructor(private readonly subject: string) {}
  public check = (): boolean => true;
  public run(_model: Model, real: Real): Promise<void> {
    real.lastRequested = this.subject;
    real.trace.command(this.subject);
    track(real, real.lifecycle.selectSubject(this.subject), (partition) => {
      real.trace.selected(this.subject, partition?.subject);
    });
    return Promise.resolve();
  }
  public toString = (): string => `select(${this.subject})`;
}

class Clear implements fc.AsyncCommand<Model, Real> {
  public check = (): boolean => true;
  public run(_model: Model, real: Real): Promise<void> {
    real.lastRequested = undefined;
    track(real, real.lifecycle.clear(), () => {
      real.trace.signedOut('clear', real.lifecycle.current()?.subject);
    });
    return Promise.resolve();
  }
  public toString = (): string => 'clear';
}

class EraseActive implements fc.AsyncCommand<Model, Real> {
  public check = (): boolean => true;
  public run(_model: Model, real: Real): Promise<void> {
    const subject = real.lifecycle.current()?.subject;
    if (subject !== undefined) {
      real.allowedErasures.add(subject);
      real.lastRequested = undefined;
      real.trace.erase(subject);
    }
    track(real, real.lifecycle.eraseActivePartition(), (erased) => {
      if (erased === true && subject !== undefined) real.trace.eraseLocalDelete(subject);
    });
    return Promise.resolve();
  }
  public toString = (): string => 'eraseActive';
}

class ProfileErased implements fc.AsyncCommand<Model, Real> {
  public constructor(private readonly subject: string) {}
  public check = (): boolean => true;
  public run(_model: Model, real: Real): Promise<void> {
    real.allowedErasures.add(this.subject);
    if (real.lastRequested === this.subject) real.lastRequested = undefined;
    real.trace.erase(this.subject);
    const [operation, started] = transition(real, () =>
      real.lifecycle.handleProfileErased(this.subject),
    );
    const checked = operation.then(() => {
      if (started && real.stored.has(this.subject)) real.leftBehind.push(this.subject);
    });
    track(real, checked, () => {
      if (started) real.trace.respond(this.subject);
    });
    return Promise.resolve();
  }
  public toString = (): string => `profileErased(${this.subject})`;
}

class SessionExpired implements fc.AsyncCommand<Model, Real> {
  public constructor(private readonly subject: string) {}
  public check = (): boolean => true;
  public run(_model: Model, real: Real): Promise<void> {
    if (real.lastRequested === this.subject) real.lastRequested = undefined;
    const [operation, started] = transition(real, () =>
      real.lifecycle.handleSessionExpired(this.subject),
    );
    track(real, operation, () => {
      if (started) real.trace.signedOut('expire', real.lifecycle.current()?.subject);
    });
    return Promise.resolve();
  }
  public toString = (): string => `sessionExpired(${this.subject})`;
}

const subject = fc.constantFrom(...subjects);
type LifecycleCommand = fc.AsyncCommand<Model, Real>;
const command = (create: () => LifecycleCommand): fc.Arbitrary<LifecycleCommand> =>
  fc.constant(null).map(create);
const commands = fc.commands<Model, Real, false>(
  [
    subject.map((value): LifecycleCommand => new Select(value)),
    command(() => new Clear()),
    command(() => new EraseActive()),
    subject.map((value): LifecycleCommand => new ProfileErased(value)),
    subject.map((value): LifecycleCommand => new SessionExpired(value)),
  ],
  { maxCommands: 12 },
);

describe('C-02 ScopedPersistenceLifecycle under interleavings', () => {
  it('keeps one open handle, honours the last request and erases only signalled subjects', async () => {
    let run = 0;
    await fc.assert(
      fc.asyncProperty(
        fc.scheduler(),
        commands,
        fc.array(fc.boolean(), { maxLength: 30 }),
        async (scheduler, program, failures) => {
          run += 1;
          const trace = new LifecycleTrace(traceSinkFromEnv(new TraceRun('c02_lifecycle', run)));
          const real = setup(scheduler, failures, trace);
          await fc.scheduledModelRun(scheduler, () => ({ model: {}, real }), program);
          await scheduler.waitFor(Promise.all(real.pending));

          expect(real.maxOpenHandles).toBeLessThanOrEqual(1);
          for (const erased of real.erased) expect(real.allowedErasures).toContain(erased);
          expect(real.leftBehind).toEqual([]);
          const current = real.lifecycle.current();
          if (current !== undefined) expect(current.subject).toBe(real.lastRequested);
          trace.finish();
        },
      ),
      { numRuns: 300 },
    );
  });
});
