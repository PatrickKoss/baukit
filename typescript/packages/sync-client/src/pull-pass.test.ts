import { existsSync, readdirSync, readFileSync } from 'node:fs';

import { isRecord, parseJson } from '@baukit/type-guards';
import { describe, expect, it } from 'vitest';

import { checkPassCursor, pagePassHorizon, type PullCursorVerdict } from './pull-pass.js';

interface CursorVector {
  name: string;
  cursor: number;
  horizonRevision: number;
  passHorizonRevision: number | null;
  verdict: PullCursorVerdict;
}

interface PageVector {
  name: string;
  nextRevision: number;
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
    expect(checkPassCursor(vector.cursor, vector.horizonRevision, vector.passHorizonRevision)).toBe(
      vector.verdict,
    );
  });

  it.each(fixture.pages)('$name', (vector) => {
    expect(pagePassHorizon(vector.nextRevision, vector.horizonRevision)).toBe(
      vector.passHorizonRevision,
    );
  });
});
