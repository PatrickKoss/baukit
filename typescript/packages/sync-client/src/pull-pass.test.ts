import { readFileSync } from 'node:fs';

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
const isPullPassVectors = (value: unknown): value is PullPassVectors =>
  isRecord(value) && Array.isArray(value['cursors']) && Array.isArray(value['pages']);
const fixture = parseJson(readFileSync(fixtureUrl, 'utf8'), isPullPassVectors);
if (fixture === undefined) throw new Error('fixture has an unexpected shape');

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
