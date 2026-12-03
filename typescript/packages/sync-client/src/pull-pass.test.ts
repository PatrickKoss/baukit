import { readFileSync } from 'node:fs';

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

const fixtureUrl = new URL('../../../../fixtures/sync/pull-pass-v1.json', import.meta.url);
const fixture = JSON.parse(readFileSync(fixtureUrl, 'utf8')) as {
  cursors: CursorVector[];
  pages: PageVector[];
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
