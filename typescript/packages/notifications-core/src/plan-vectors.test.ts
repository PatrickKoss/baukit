import { readFileSync } from 'node:fs';

import { isRecord, parseJson } from '@baukit/type-guards';
import { describe, expect, it } from 'vitest';

import {
  notificationPlanVectorChecks,
  type NotificationPlanVectorFixture,
} from './plan-vectors.js';

const fixtureUrl = new URL(
  '../../../../fixtures/notifications/plan-vectors-v1.json',
  import.meta.url,
);
const isNotificationPlanVectorFixture = (value: unknown): value is NotificationPlanVectorFixture =>
  isRecord(value) && Array.isArray(value['cases']);
const fixture = parseJson(readFileSync(fixtureUrl, 'utf8'), isNotificationPlanVectorFixture);
if (fixture === undefined) throw new Error('fixture has an unexpected shape');

describe('notification plan vectors', () => {
  it('reads version 1 of the shared vectors', () => {
    expect(fixture.version).toBe(1);
    const errorCases = fixture.cases.filter((entry) => 'error' in entry.expected);
    expect(errorCases.length).toBeGreaterThan(0);
    expect(errorCases.length).toBeLessThan(fixture.cases.length);
  });

  it.each(notificationPlanVectorChecks(fixture))('$label', ({ actual, expected }) => {
    expect(actual()).toEqual(expected);
  });
});
