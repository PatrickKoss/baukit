import { spawnSync } from 'node:child_process';
import { resolve } from 'node:path';

/**
 * Where `baukit models trace --collect` reads the traces and the TLA+ specs,
 * and the compose file whose `trace-export` service writes the events the
 * database committed next to the trace files.
 */
export interface TraceCheck {
  readonly dir: string;
  readonly models: string;
  readonly baukit: string;
  readonly compose: string;
}

export interface RunResult {
  readonly status: number | null;
  readonly stdout: string;
  readonly stderr: string;
  readonly error?: Error;
}

export type Run = (command: string, args: readonly string[], env?: Readonly<Record<string, string>>) => RunResult;

function nonEmpty(value: string | undefined): string | undefined {
  return value === undefined || value === '' ? undefined : value;
}

/**
 * The trace check this run asked for, or `undefined` when `E2E_TRACE_DIR` is
 * unset. `BAUKIT_MODELS_DIR` names the `models` directory of the baukit
 * checkout the backend was built against; `BAUKIT_BIN` defaults to `baukit`
 * and `E2E_TRACE_COMPOSE_FILE` to the product's `../compose.yaml`.
 */
export function traceCheckFromEnv(env: NodeJS.ProcessEnv): TraceCheck | undefined {
  const dir = nonEmpty(env['E2E_TRACE_DIR']);
  if (dir === undefined) {
    return undefined;
  }
  const models = nonEmpty(env['BAUKIT_MODELS_DIR']);
  if (models === undefined) {
    throw new Error('E2E_TRACE_DIR is set, so BAUKIT_MODELS_DIR must name the baukit models directory.');
  }
  return {
    dir: resolve(dir),
    models,
    baukit: nonEmpty(env['BAUKIT_BIN']) ?? 'baukit',
    compose: resolve(nonEmpty(env['E2E_TRACE_COMPOSE_FILE']) ?? '../compose.yaml'),
  };
}

function report(result: RunResult): string {
  return `${result.stdout}${result.stderr}`.trim();
}

/** Writes `baukit_trace_events` into the trace directory as `database.ndjson`. */
function exportDatabaseEvents(check: TraceCheck, run: Run): void {
  const result = run('docker', ['compose', '-f', check.compose, 'run', '--rm', 'trace-export'], {
    BAUKIT_TRACE_HOST_DIR: check.dir,
  });
  if (result.error !== undefined || result.status !== 0) {
    const reason = result.error?.message ?? `exit ${String(result.status)}`;
    throw new Error(`Could not export the database trace events (${reason}):\n${report(result)}`);
  }
}

/** Throws with collect's report, which names the first unmatched line and its action, unless every trace is accepted. */
export function checkTraces(check: TraceCheck, run: Run): string {
  exportDatabaseEvents(check, run);
  const result = run(check.baukit, ['models', 'trace', '--collect', check.dir, '--models', check.models]);
  if (result.error !== undefined) {
    throw new Error(`Could not run ${check.baukit}: ${result.error.message}`);
  }
  if (result.status !== 0) {
    throw new Error(`Trace validation failed with exit ${String(result.status)}:\n${report(result)}`);
  }
  return report(result);
}

export const spawnRun: Run = (command, args, env) => {
  const result = spawnSync(command, args, { encoding: 'utf8', env: { ...process.env, ...env } });
  return {
    status: result.status,
    stdout: result.stdout,
    stderr: result.stderr,
    ...(result.error === undefined ? {} : { error: result.error }),
  };
};
