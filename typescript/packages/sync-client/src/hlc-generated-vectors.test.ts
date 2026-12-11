import { existsSync, readdirSync, readFileSync } from 'node:fs';

import { isRecord, isSafeInteger, parseJson } from '@baukit/type-guards';
import { describe, expect, it } from 'vitest';

import {
  encodeHybridLogicalTimestamp,
  type HlcStep,
  HybridLogicalClockError,
  nowStep,
  observeStep,
} from './hlc.js';

interface VectorStep {
  op: 'now' | 'observe';
  physical: number;
  remote: number | null;
  expect: { state: HlcStep; timestamp: number } | { error: string };
}

interface VectorTrace {
  name: string;
  start: HlcStep;
  steps: VectorStep[];
}

interface GeneratedVectors {
  maxDriftMs: number;
  traces: VectorTrace[];
}

const fixtureUrl = new URL('../../../../fixtures/sync/hlc-generated-v1.json', import.meta.url);
const regressionsUrl = new URL('../../../../fixtures/sync/regressions/', import.meta.url);
const isGeneratedVectors = (value: unknown): value is GeneratedVectors =>
  isRecord(value) && Array.isArray(value['traces']) && isSafeInteger(value['maxDriftMs']);

function load(url: URL): GeneratedVectors {
  const vectors = parseJson(readFileSync(url, 'utf8'), isGeneratedVectors);
  if (vectors === undefined) throw new Error(`${url.pathname} has an unexpected shape`);
  return vectors;
}

/** Counterexamples scripts/twin-diff found, kept as permanent cases. */
const regressions = existsSync(regressionsUrl)
  ? readdirSync(regressionsUrl)
      .filter((name) => name.startsWith('hlc-') && name.endsWith('.json'))
      .map((name) => load(new URL(name, regressionsUrl)))
  : [];
const traces = [load(fixtureUrl), ...regressions].flatMap((vectors) =>
  vectors.traces.map((trace) => [trace.name, trace, vectors.maxDriftMs] as const),
);

function run(state: HlcStep, step: VectorStep, maxDriftMs: number): VectorStep['expect'] {
  try {
    const next =
      step.op === 'now'
        ? nowStep(state, step.physical)
        : observeStep(state, step.physical, step.remote ?? 0, maxDriftMs);
    return { state: next, timestamp: encodeHybridLogicalTimestamp(next[0], next[1]) };
  } catch (error) {
    if (error instanceof HybridLogicalClockError) return { error: error.code };
    throw error;
  }
}

describe('generated HLC vectors (D-01)', () => {
  it.each(traces)('%s', (_name, trace, maxDriftMs) => {
    let state = trace.start;
    for (const step of trace.steps) {
      const actual = run(state, step, maxDriftMs);
      expect(actual).toEqual(step.expect);
      if ('state' in actual) state = actual.state;
    }
  });
});
