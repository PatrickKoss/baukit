import { appendFileSync, mkdirSync } from 'node:fs';
import { join } from 'node:path';

import { encodeLine, isTraceName, type TraceRecord } from './encode.js';
import { TraceError } from './error.js';

export const TRACE_DIR_ENV = 'BAUKIT_TRACE_DIR';

const I64_MAX = 9223372036854775807n;
const RUN_NAME = /^[A-Za-z0-9_-]+$/;

/**
 * Port for writing trace events. `emit` never throws, so instrumented code needs no error path.
 * The first failure is kept, later events are dropped, and `finish` throws it.
 */
export interface TraceSink {
  emit(record: TraceRecord): void;
  /** Ticks the Lamport clock for a message this process sends and returns the timestamp. */
  sendClock(): bigint;
  /** Merges a Lamport timestamp received from another process. */
  observeClock(remote: bigint): void;
  /** Throws the first error since the sink was created. */
  finish(): void;
}

/** Names one traced test run. The file sink writes `<model>/<test>-<seed>.ndjson`. */
export class TraceRun {
  public constructor(
    public readonly test: string,
    public readonly seed: number,
  ) {
    if (!RUN_NAME.test(test))
      throw new TraceError('invalid_name', `invalid test ${JSON.stringify(test)}`);
    if (!Number.isSafeInteger(seed) || seed < 0) {
      throw new TraceError('out_of_range', `seed ${String(seed)} is out of range`);
    }
  }

  public filePath(dir: string, model: string): string {
    return join(dir, model, `${this.test}-${String(this.seed)}.ndjson`);
  }
}

export class LamportClock {
  private time = 0n;

  public now(): bigint {
    return this.time;
  }

  public tick(): bigint {
    return this.advance(this.time);
  }

  public observe(remote: bigint): bigint {
    return this.advance(remote > this.time ? remote : this.time);
  }

  private advance(from: bigint): bigint {
    if (from >= I64_MAX)
      throw new TraceError('out_of_range', `clock ${(from + 1n).toString()} is out of range`);
    this.time = from + 1n;
    return this.time;
  }
}

export class NoopTraceSink implements TraceSink {
  public emit(): void {
    return undefined;
  }

  public sendClock(): bigint {
    return 0n;
  }

  public observeClock(): void {
    return undefined;
  }

  public finish(): void {
    return undefined;
  }
}

/** Writes one file per model, each numbering its lines from 1. */
export class NdjsonFileSink implements TraceSink {
  private readonly clock = new LamportClock();
  private readonly seqs = new Map<string, bigint>();
  private error: TraceError | undefined;

  public constructor(
    private readonly dir: string,
    public readonly run: TraceRun,
  ) {}

  public emit(record: TraceRecord): void {
    this.guard(() => {
      if (!isTraceName(record.model)) {
        throw new TraceError('invalid_name', `invalid model ${JSON.stringify(record.model)}`);
      }
      const seq = (this.seqs.get(record.model) ?? 0n) + 1n;
      const line = encodeLine(seq, this.clock.tick(), record);
      const path = this.run.filePath(this.dir, record.model);
      write(path, `${line}\n`, seq === 1n);
      this.seqs.set(record.model, seq);
    });
  }

  public sendClock(): bigint {
    this.guard(() => this.clock.tick());
    return this.clock.now();
  }

  public observeClock(remote: bigint): void {
    this.guard(() => this.clock.observe(remote));
  }

  public finish(): void {
    const error = this.error;
    this.error = undefined;
    if (error !== undefined) throw error;
  }

  private guard(operation: () => unknown): void {
    if (this.error !== undefined) return;
    try {
      operation();
    } catch (cause) {
      this.error =
        cause instanceof TraceError ? cause : new TraceError('io', String(cause), { cause });
    }
  }
}

function write(path: string, line: string, create: boolean): void {
  try {
    if (create) mkdirSync(join(path, '..'), { recursive: true });
    appendFileSync(path, line, { flag: create ? 'w' : 'a' });
  } catch (cause) {
    throw new TraceError('io', `trace file ${path}: ${String(cause)}`, { cause });
  }
}

export type SelectedTraceSink = NdjsonFileSink | NoopTraceSink;

/** The file sink when `BAUKIT_TRACE_DIR` is set and not empty, else the no-op sink. */
export function selectTraceSink(
  run: TraceRun,
  env: Readonly<Record<string, string | undefined>>,
): SelectedTraceSink {
  const dir = env[TRACE_DIR_ENV];
  return dir === undefined || dir === '' ? new NoopTraceSink() : new NdjsonFileSink(dir, run);
}

/** `selectTraceSink` over this process's environment. */
export const traceSinkFromEnv = (run: TraceRun): SelectedTraceSink =>
  selectTraceSink(run, process.env);
