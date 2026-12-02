import { describe, expect, it } from 'vitest';

import { checkTraces, traceCheckFromEnv, type Run, type RunResult } from './trace-check';

const check = { dir: '/traces', models: '/baukit/models', baukit: 'baukit' };

function recording(result: RunResult): { run: Run; calls: [string, readonly string[]][] } {
  const calls: [string, readonly string[]][] = [];
  return {
    calls,
    run: (command, args) => {
      calls.push([command, args]);
      return result;
    },
  };
}

describe('traceCheckFromEnv', () => {
  it('skips the check without E2E_TRACE_DIR', () => {
    expect(traceCheckFromEnv({})).toBeUndefined();
    expect(traceCheckFromEnv({ E2E_TRACE_DIR: '' })).toBeUndefined();
  });

  it('requires the models directory once traces are asked for', () => {
    expect(() => traceCheckFromEnv({ E2E_TRACE_DIR: '/traces' })).toThrow(/BAUKIT_MODELS_DIR/);
  });

  it('defaults the binary to baukit and honours BAUKIT_BIN', () => {
    const env = { E2E_TRACE_DIR: '/traces', BAUKIT_MODELS_DIR: '/baukit/models' };
    expect(traceCheckFromEnv(env)).toEqual(check);
    expect(traceCheckFromEnv({ ...env, BAUKIT_BIN: '/bin/bk' })?.baukit).toBe('/bin/bk');
  });
});

describe('checkTraces', () => {
  it('runs collect over the trace directory with the models', () => {
    const { run, calls } = recording({ status: 0, stdout: 'ok    a.ndjson (accepted)\n', stderr: '' });
    expect(checkTraces(check, run)).toBe('ok    a.ndjson (accepted)');
    expect(calls).toEqual([
      ['baukit', ['models', 'trace', '--collect', '/traces', '--models', '/baukit/models']],
    ]);
  });

  it('fails with the first unmatched line and its action', () => {
    const report =
      'FAIL  out/JobLease/j.ndjson: expected accepted, got rejected at line 3\n' +
      'line 3: {"event":"Complete"}\nevent: Complete\n';
    const { run } = recording({ status: 1, stdout: report, stderr: '' });
    expect(() => checkTraces(check, run)).toThrow(/exit 1:\n.*rejected at line 3\nline 3: .*\nevent: Complete/);
  });

  it('fails when the binary cannot start', () => {
    const { run } = recording({ status: null, stdout: '', stderr: '', error: new Error('ENOENT') });
    expect(() => checkTraces(check, run)).toThrow('Could not run baukit: ENOENT');
  });
});
