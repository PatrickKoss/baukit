import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { isRecord } from '@baukit/type-guards';
import { expect, it } from 'vitest';

import { PERMISSION_LABELS, permissionLabel } from './permission-labels';

function backendScopes(): string[] {
  const path = join(import.meta.dirname, '../../../backend/permissions.json');
  const file: unknown = JSON.parse(readFileSync(path, 'utf8'));
  if (!isRecord(file) || !Array.isArray(file['permissions'])) throw new Error(`${path} is broken.`);
  return file['permissions'].map((permission: unknown) =>
    isRecord(permission) ? String(permission['scope']) : '',
  );
}

it('has a text in every language for each permission of the backend, and no other', () => {
  expect(Object.keys(PERMISSION_LABELS).sort()).toEqual(backendScopes().sort());
  const labels = Object.values(PERMISSION_LABELS).flatMap(({ en, de }) => [en, de]);
  expect(labels.filter((label) => label.trim() === '')).toEqual([]);
});

it.each([
  ['sales_reports:read', 'sales reports: read'],
  ['audit-log:export:all', 'audit log: export:all'],
  ['everything', 'everything'],
])('shows the unknown scope %s as %s', (scope, label) => {
  expect(permissionLabel('en', scope)).toBe(label);
  expect(permissionLabel('de', scope)).toBe(label);
});
