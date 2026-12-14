import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { Linter } from 'eslint';
import { baukitPlugin } from '../plugin.js';

describe('a rule that needs types', () => {
  for (const rule of ['no-missing-hermes-api', 'no-text-instant-order', 'secure-store-key']) {
    it(`${rule} stops the run without type information`, () => {
      const config = { plugins: { baukit: baukitPlugin }, rules: { [`baukit/${rule}`]: 'error' } };
      assert.throws(
        () => new Linter().verify("'a'.localeCompare('b');", config),
        new RegExp(`baukit/${rule} needs type information`),
      );
    });
  }
});
