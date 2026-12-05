{% if not context.auth_enabled %}import limitsFixture from '../../../limits.json';
import {
  checkTrimmedUnicodeScalars,
  enforceLimit,
  parseLimitsPolicy,
} from '@baukit/data-contracts/limits';

export const LIMITS_POLICY = parseLimitsPolicy(limitsFixture, {
  version: 1,
  sections: {
    text: ['max_characters'],
    collection: ['max_elements'],
    document: ['max_bytes'],
    rows: ['max_count'],
    body: ['max_bytes'],
    batch: ['max_items'],
    ranges: ['interval_seconds'],
  },
  rangeKeys: ['ranges.interval_seconds'],
});

export function checkText(field: string, value: string): void {
  enforceLimit(field, 'text_too_long', () =>
    checkTrimmedUnicodeScalars(value, LIMITS_POLICY.text.max_characters),
  );
}
{% endif %}