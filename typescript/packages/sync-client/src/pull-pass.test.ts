import { existsSync, readdirSync, readFileSync } from 'node:fs';

import { isRecord, parseJson } from '@baukit/type-guards';
import { describe, expect, it } from 'vitest';

import { checkPassCursor, pagePassHorizon, type PullCursorVerdict } from './pull-pass.js';

interface CursorVector {
  name: string;
  cursor: number;
  withinRevision?: boolean;
  horizonRevision: number;
  passHorizonRevision: number | null;
  verdict: PullCursorVerdict;
}

interface PageVector {
  name: string;
  nextRevision: number;
  withinRevision?: boolean;
  horizonRevision: number;
  passHorizonRevision: number | null;
}

interface PullPassVectors {
  cursors: CursorVector[];
  pages: PageVector[];
}

const fixtureUrl = new URL('../../../../fixtures/sync/pull-pass-v1.json', import.meta.url);
const regressionsUrl = new URL('../../../../fixtures/sync/regressions/', import.meta.url);
const isPullPassVectors = (value: unknown): value is PullPassVectors =>
  isRecord(value) && Array.isArray(value['cursors']) && Array.isArray(value['pages']);

function load(url: URL): PullPassVectors {
  const vectors = parseJson(readFileSync(url, 'utf8'), isPullPassVectors);
  if (vectors === undefined) throw new Error(`${url.pathname} has an unexpected shape`);
  return vectors;
}

/** Counterexamples scripts/twin-diff found, kept as permanent cases. */
const regressions = existsSync(regressionsUrl)
  ? readdirSync(regressionsUrl)
      .filter((name) => name.startsWith('pull-') && name.endsWith('.json'))
      .map((name) => load(new URL(name, regressionsUrl)))
  : [];
const documents = [load(fixtureUrl), ...regressions];
const fixture = {
  cursors: documents.flatMap((vectors) => vectors.cursors),
  pages: documents.flatMap((vectors) => vectors.pages),
};

describe('resync pass vectors shared with baukit-sync', () => {
  it.each(fixture.cursors)('$name', (vector) => {
    const cursor = { revision: vector.cursor, withinRevision: vector.withinRevision ?? false };
    expect(checkPassCursor(cursor, vector.horizonRevision, vector.passHorizonRevision)).toBe(
      vector.verdict,
    );
  });

  it.each(fixture.pages)('$name', (vector) => {
    const next = { revision: vector.nextRevision, withinRevision: vector.withinRevision ?? false };
    expect(pagePassHorizon(next, vector.horizonRevision)).toBe(vector.passHorizonRevision);
  });

  it('reads a plain number as past every row of its revision', () => {
    expect(checkPassCursor(42, 42, null)).toBe('accept');
    expect(checkPassCursor(41, 42, null)).toBe('resync_required');
    expect(pagePassHorizon(42, 42)).toBeNull();
    expect(pagePassHorizon(41, 42)).toBe(42);
  });
});
