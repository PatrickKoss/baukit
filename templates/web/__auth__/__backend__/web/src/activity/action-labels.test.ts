import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import {
  EMPTY_ACTIVITY_FORM,
  MAX_ACTIVITY_ACTIONS,
  planActivitySearch,
} from '@baukit/api-runtime/activity';
import { isRecord, isStringArray } from '@baukit/type-guards';
import { expect, it } from 'vitest';

import { ACTION_LABELS, ACTIVITY_KINDS, knownActions } from './action-labels';

function backendCodes(): readonly string[] {
  const path = join(import.meta.dirname, '../../../backend/activity-actions.json');
  const file: unknown = JSON.parse(readFileSync(path, 'utf8'));
  if (!isRecord(file) || !isStringArray(file['actions'])) throw new Error(`${path} is broken.`);
  return file['actions'];
}

it('has a text in every language for each action of the backend, and no other', () => {
  expect(Object.keys(ACTION_LABELS).sort()).toEqual([...backendCodes()].sort());
  const labels = Object.values(ACTION_LABELS).flatMap(({ en, de }) => [en, de]);
  expect(labels.filter((label) => label.trim() === '')).toEqual([]);
});

it.each(ACTIVITY_KINDS)('can ask for all actions of the kind %s at once', (kind) => {
  const actions = Object.values(ACTION_LABELS).filter((label) => label.kind === kind);
  expect(actions).not.toEqual([]);
  expect(actions.length).toBeLessThanOrEqual(MAX_ACTIVITY_ACTIONS);
});

it('finds the same deletions in both languages', () => {
  const codes = (language: 'en' | 'de', text: string) => {
    const plan = planActivitySearch({ ...EMPTY_ACTIVITY_FORM, text }, knownActions(language), []);
    return plan.status === 'ready' ? plan.search.actions : plan.status;
  };
  expect(codes('en', 'deleted')).toContain('item.deleted');
  expect(codes('de', 'gelöscht')).toEqual(codes('en', 'deleted'));
});
