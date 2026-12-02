import { spawnSync } from 'node:child_process';

/** Where `baukit models trace --collect` reads the traces and the TLA+ specs. */
export interface TraceCheck {
  readonly dir: string;
  readonly models: string;
  readonly baukit: string;
}

export interface RunResult {
  readonly status: number | null;
  readonly stdout: string;
  readonly stderr: string;
  readonly error?: Error;
}

export type Run = (command: string, args: readonly string[]) => RunResult;

function nonEmpty(value: string | undefined): string | undefined {
  return value === undefined || value === '' ? undefined : value;
}

/**
 * The trace check this run asked for, or `undefined` when `E2E_TRACE_DIR` is
 * unset. `BAUKIT_MODELS_DIR` names the `models` directory of the baukit
 * checkout the backend was built against; `BAUKIT_BIN` defaults to `baukit`.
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
  return { dir, models, baukit: nonEmpty(env['BAUKIT_BIN']) ?? 'baukit' };
}

/** Throws with collect's report, which names the first unmatched line and its action, unless every trace is accepted. */
export function checkTraces(check: TraceCheck, run: Run): string {
  const result = run(check.baukit, ['models', 'trace', '--collect', check.dir, '--models', check.models]);
  if (result.error !== undefined) {
    throw new Error(`Could not run ${check.baukit}: ${result.error.message}`);
  }
  const report = `${result.stdout}${result.stderr}`.trim();
  if (result.status !== 0) {
    throw new Error(`Trace validation failed with exit ${String(result.status)}:\n${report}`);
  }
  return report;
}

export const spawnRun: Run = (command, args) => {
  const result = spawnSync(command, args, { encoding: 'utf8' });
  return {
    status: result.status,
    stdout: result.stdout,
    stderr: result.stderr,
    ...(result.error === undefined ? {} : { error: result.error }),
  };
};
