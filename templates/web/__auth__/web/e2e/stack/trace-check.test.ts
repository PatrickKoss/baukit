import { resolve } from 'node:path';

import { describe, expect, it } from 'vitest';

import { checkTraces, traceCheckFromEnv, type Run, type RunResult } from './trace-check';

const check = {
  dir: '/traces',
  models: '/baukit/models',
  baukit: 'baukit',
  compose: '/app/compose.yaml',
};
type Call = [string, readonly string[], Readonly<Record<string, string>> | undefined];

const exported: RunResult = { status: 0, stdout: '', stderr: '' };
const exportCall: Call = [
  'docker',
  ['compose', '-f', '/app/compose.yaml', 'run', '--rm', 'trace-export'],
  { BAUKIT_TRACE_HOST_DIR: '/traces' },
];

function recording(...results: RunResult[]): { run: Run; calls: Call[] } {
  const calls: Call[] = [];
  return {
    calls,
    run: (command, args, env) => {
      calls.push([command, args, env]);
      return results[calls.length - 1] ?? exported;
    },
  };
}

describe('traceCheckFromEnv', () => {
  it('skips the check without E2E_TRACE_DIR', () => {
    expect(traceCheckFromEnv({})).toBeUndefined();
    expect(traceCheckFromEnv({ E2E_TRACE_DIR: '' })).toBeUndefined();
  });

  it('defaults the models directory to the product root', () => {
    expect(traceCheckFromEnv({ E2E_TRACE_DIR: '/traces' })?.models).toBe(resolve('../models'));
  });

  it('defaults the binary to baukit and the compose file to the product root', () => {
    const env = { E2E_TRACE_DIR: '/traces', BAUKIT_MODELS_DIR: '/baukit/models' };
    expect(traceCheckFromEnv(env)).toEqual({ ...check, compose: resolve('../compose.yaml') });
    expect(traceCheckFromEnv({ ...env, BAUKIT_BIN: '/bin/bk' })?.baukit).toBe('/bin/bk');
    expect(
      traceCheckFromEnv({ ...env, E2E_TRACE_COMPOSE_FILE: '/app/compose.yaml' })?.compose,
    ).toBe('/app/compose.yaml');
  });

  it('resolves a relative trace directory, which compose would read from the product root', () => {
    const env = { E2E_TRACE_DIR: 'traces', BAUKIT_MODELS_DIR: '/baukit/models' };
    expect(traceCheckFromEnv(env)?.dir).toBe(resolve('traces'));
  });
});

describe('checkTraces', () => {
  it('exports the database events, then runs collect over the trace directory', () => {
    const { run, calls } = recording(exported, {
      status: 0,
      stdout: 'ok    a.ndjson (accepted)\n',
      stderr: '',
    });
    expect(checkTraces(check, run)).toBe('ok    a.ndjson (accepted)');
    expect(calls).toEqual([
      exportCall,
      [
        'baukit',
        ['models', 'trace', '--collect', '/traces', '--models', '/baukit/models'],
        undefined,
      ],
    ]);
  });

  it('fails before collecting when the export fails', () => {
    const { run, calls } = recording({ status: 1, stdout: '', stderr: 'no such service' });
    expect(() => checkTraces(check, run)).toThrow(
      /database trace events \(exit 1\):\nno such service/,
    );
    expect(calls).toHaveLength(1);
  });

  it('fails with the first unmatched line and its action', () => {
    const report =
      'FAIL  out/JobLease/j.ndjson: expected accepted, got rejected at line 3\n' +
      'line 3: {"event":"Complete"}\nevent: Complete\n';
    const { run } = recording(exported, { status: 1, stdout: report, stderr: '' });
    expect(() => checkTraces(check, run)).toThrow(
      /exit 1:\n.*rejected at line 3\nline 3: .*\nevent: Complete/,
    );
  });

  it('fails when the binary cannot start', () => {
    const { run } = recording(exported, {
      status: null,
      stdout: '',
      stderr: '',
      error: new Error('ENOENT'),
    });
    expect(() => checkTraces(check, run)).toThrow('Could not run baukit: ENOENT');
  });
});
