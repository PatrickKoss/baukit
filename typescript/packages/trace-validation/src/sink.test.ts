import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

import { afterEach, describe, expect, it } from 'vitest';

import { TraceError } from './error.js';
import {
  LamportClock,
  NdjsonFileSink,
  NoopTraceSink,
  selectTraceSink,
  TRACE_DIR_ENV,
  traceSinkFromEnv,
  TraceRun,
} from './sink.js';

const directories: string[] = [];
const scratch = (): string => {
  const dir = mkdtempSync(join(tmpdir(), 'trace-validation-'));
  directories.push(dir);
  return dir;
};

afterEach(() => {
  for (const dir of directories.splice(0)) rmSync(dir, { recursive: true, force: true });
});

const lines = (path: string): string[] => readFileSync(path, 'utf8').trimEnd().split('\n');

describe('TraceRun', () => {
  it('names the file <dir>/<model>/<test>-<seed>.ndjson', () => {
    expect(new TraceRun('c02_lifecycle', 7).filePath('/t', 'ClientAccountSwitch')).toBe(
      join('/t', 'ClientAccountSwitch', 'c02_lifecycle-7.ndjson'),
    );
  });

  it.each(['', 'a b', 'a/b', 'ä'])('rejects the test name %j', (test) => {
    expect(() => new TraceRun(test, 1)).toThrow(expect.objectContaining({ kind: 'invalid_name' }));
  });

  it('rejects a negative seed', () => {
    expect(() => new TraceRun('t', -1)).toThrow(expect.objectContaining({ kind: 'out_of_range' }));
  });
});

describe('NdjsonFileSink', () => {
  it('numbers each model file from 1 and stamps one Lamport clock across files', () => {
    const dir = scratch();
    const sink = new NdjsonFileSink(dir, new TraceRun('run', 3));
    sink.emit({ model: 'A', node: 'n', event: 'E', args: { k: 1 } });
    sink.emit({ model: 'B', node: 'n', event: 'E' });
    sink.emit({ model: 'A', node: 'n', event: 'F', state: { s: 'x' } });
    sink.finish();

    expect(lines(join(dir, 'A', 'run-3.ndjson'))).toEqual([
      '{"v":1,"model":"A","seq":1,"clock":1,"node":"n","event":"E","args":{"k":1},"state":{}}',
      '{"v":1,"model":"A","seq":2,"clock":3,"node":"n","event":"F","args":{},"state":{"s":"x"}}',
    ]);
    expect(lines(join(dir, 'B', 'run-3.ndjson'))).toEqual([
      '{"v":1,"model":"B","seq":1,"clock":2,"node":"n","event":"E","args":{},"state":{}}',
    ]);
  });

  it('replaces a file left by an earlier run with the same name', () => {
    const dir = scratch();
    const first = new NdjsonFileSink(dir, new TraceRun('run', 1));
    first.emit({ model: 'A', node: 'n', event: 'Old' });
    const second = new NdjsonFileSink(dir, new TraceRun('run', 1));
    second.emit({ model: 'A', node: 'n', event: 'New' });
    expect(lines(join(dir, 'A', 'run-1.ndjson'))).toHaveLength(1);
    expect(lines(join(dir, 'A', 'run-1.ndjson'))[0]).toContain('"event":"New"');
  });

  it('keeps the first error, drops later events and throws it from finish once', () => {
    const dir = scratch();
    const sink = new NdjsonFileSink(dir, new TraceRun('run', 1));
    sink.emit({ model: 'A', node: 'n', event: 'E' });
    sink.emit({ model: 'A', node: 'n', event: 'E', args: { 'bad key': 1 } });
    sink.emit({ model: 'Bad-Model', node: 'n', event: 'E' });
    sink.emit({ model: 'A', node: 'n', event: 'Later' });

    expect(() => {
      sink.finish();
    }).toThrow(expect.objectContaining({ kind: 'invalid_key' }));
    expect(() => {
      sink.finish();
    }).not.toThrow();
    expect(lines(join(dir, 'A', 'run-1.ndjson'))).toHaveLength(1);
  });

  it('reports an invalid model name before touching the file system', () => {
    const dir = scratch();
    const sink = new NdjsonFileSink(dir, new TraceRun('run', 1));
    sink.emit({ model: '../escape', node: 'n', event: 'E' });
    expect(() => {
      sink.finish();
    }).toThrow(expect.objectContaining({ kind: 'invalid_name' }));
  });

  it('reports a write failure as an io error', () => {
    const dir = scratch();
    writeFileSync(join(dir, 'A'), 'a file where the model directory should be');
    const sink = new NdjsonFileSink(dir, new TraceRun('run', 1));
    sink.emit({ model: 'A', node: 'n', event: 'E' });
    expect(() => {
      sink.finish();
    }).toThrow(TraceError);
  });

  it('moves the clock past a remote timestamp', () => {
    const dir = scratch();
    const sink = new NdjsonFileSink(dir, new TraceRun('run', 1));
    expect(sink.sendClock()).toBe(1n);
    sink.observeClock(10n);
    sink.emit({ model: 'A', node: 'n', event: 'E' });
    expect(lines(join(dir, 'A', 'run-1.ndjson'))[0]).toContain('"clock":12');
  });
});

describe('LamportClock', () => {
  it('stops at i64::MAX', () => {
    const clock = new LamportClock();
    clock.observe(9223372036854775806n);
    expect(clock.now()).toBe(9223372036854775807n);
    expect(() => clock.tick()).toThrow(expect.objectContaining({ kind: 'out_of_range' }));
  });
});

describe('selectTraceSink', () => {
  const run = new TraceRun('run', 1);

  it('writes files when the trace directory is set', () => {
    expect(selectTraceSink(run, { [TRACE_DIR_ENV]: '/t' })).toBeInstanceOf(NdjsonFileSink);
  });

  it.each([{}, { [TRACE_DIR_ENV]: '' }])('drops events without a trace directory (%j)', (env) => {
    const sink = selectTraceSink(run, env);
    expect(sink).toBeInstanceOf(NoopTraceSink);
    sink.emit({ model: 'Bad-Model', node: '', event: '' });
    expect(() => {
      sink.finish();
    }).not.toThrow();
  });

  it('reads BAUKIT_TRACE_DIR from the process environment', () => {
    const saved = process.env[TRACE_DIR_ENV];
    try {
      process.env[TRACE_DIR_ENV] = '/t';
      expect(traceSinkFromEnv(run)).toBeInstanceOf(NdjsonFileSink);
      process.env[TRACE_DIR_ENV] = '';
      expect(traceSinkFromEnv(run)).toBeInstanceOf(NoopTraceSink);
    } finally {
      process.env[TRACE_DIR_ENV] = saved ?? '';
    }
  });
});
