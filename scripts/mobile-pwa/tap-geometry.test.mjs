import assert from 'node:assert/strict';
import { test } from 'node:test';

import { tapAreaProblems } from './tap-geometry.mjs';

const box = (left, top, width, height) => ({
  left,
  top,
  right: left + width,
  bottom: top + height,
});

const control = (name, area, change = {}) => ({
  role: 'button',
  name,
  display: 'flex',
  hasTextBeside: false,
  box: area,
  clips: [],
  ...change,
});

const problems = (controls, clips = []) => tapAreaProblems({ controls, clips });

test('accepts controls of the smallest size that touch each other', () => {
  const controls = [control('Save', box(0, 0, 44, 44)), control('Cancel', box(44, 0, 44, 43.6))];
  assert.deepEqual(problems(controls), []);
});

test('names a control that is too low or too narrow with its size', () => {
  const low = control('Delete profile', box(0, 0, 272, 41.25), { role: 'link', display: 'block' });
  const narrow = control('More', box(0, 100, 30, 44));
  assert.deepEqual(problems([low, narrow]), [
    'link "Delete profile" is 272 x 41.3, smaller than 44 x 44',
    'button "More" is 30 x 44, smaller than 44 x 44',
  ]);
});

test('accepts a low link only inside a running sentence', () => {
  const sentence = { role: 'link', display: 'inline', hasTextBeside: true };
  const low = box(10, 10, 60, 18);
  assert.deepEqual(problems([control('terms', low, sentence)]), []);
  for (const change of [{ role: 'button' }, { display: 'block' }, { hasTextBeside: false }]) {
    assert.equal(problems([control('terms', low, { ...sentence, ...change })]).length, 1);
  }
});

test('names two controls that overlap with the shared area', () => {
  const controls = [control('Change', box(0, 0, 80, 44)), control('Remove', box(70, 40, 80, 44))];
  assert.deepEqual(problems(controls), ['button "Change" and button "Remove" overlap by 10 x 4']);
});

test('ignores the part of a control that its scroll area hides behind another one', () => {
  const scrollArea = box(0, 0, 320, 500);
  const scrolled = control('Sign out', box(0, 480, 320, 44), { clips: [0] });
  const tab = control('Profile', box(0, 500, 80, 56), { role: 'link' });
  assert.deepEqual(problems([scrolled, tab], [scrollArea]), []);
  assert.equal(problems([scrolled, tab], [box(0, 0, 320, 510)]).length, 1);
});

test('compares neighbours in one scroll area also below its visible part', () => {
  const controls = [
    control('First', box(0, 600, 320, 44), { clips: [0] }),
    control('Second', box(0, 640, 320, 44), { clips: [0] }),
  ];
  assert.deepEqual(problems(controls, [box(0, 0, 320, 500)]), [
    'button "First" and button "Second" overlap by 320 x 4',
  ]);
});
