import assert from 'node:assert/strict';
import { test } from 'node:test';

import { axeProblems } from './axe-findings.mjs';

const finding = (id, node) => ({
  id,
  help: `Help of ${id}`,
  impact: 'minor',
  nodes: [{ target: ['#first'], any: [], ...node }],
});

test('names the rule, the element and the reason of every violation', () => {
  const violations = [
    finding('label', { target: ['#name'], failureSummary: 'Fix any of:\n  No label' }),
    finding('list', { target: [['#host', 'ul']], failureSummary: 'Fix all of:\n  A stray child' }),
  ];
  assert.deepEqual(axeProblems({ violations, incomplete: [] }), [
    'label at #name: Help of label. Fix any of: No label',
    'list at #host ul: Help of list. Fix all of: A stray child',
  ]);
});

test('reports text without a measured contrast, and no other unfinished check', () => {
  const any = [{ message: 'The background is an image' }];
  const incomplete = [finding('color-contrast', { any }), finding('aria-hidden-focus')];
  assert.deepEqual(axeProblems({ violations: [], incomplete }), [
    'color-contrast at #first: Help of color-contrast. The background is an image',
  ]);
});
