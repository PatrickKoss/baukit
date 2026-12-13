import fc from 'fast-check';
import { describe, expect, it } from 'vitest';

import { compareInstants } from './index.js';

describe('compareInstants', () => {
  it.each([
    ['2026-03-01T10:00:00Z', '2026-03-01T10:00:00.5Z'],
    ['2026-03-01T12:30:00+02:00', '2026-03-01T11:00:00Z'],
    ['2026-03-01T23:00:00Z', '2026-03-01T22:30:00-01:00'],
    ['2026-03-01T10:00:00.123456Z', '2026-03-01T10:00:00.123457Z'],
    ['2026-03-01T10:00:00.09Z', '2026-03-01T10:00:00.1Z'],
    ['1969-12-31T23:59:59.1Z', '1969-12-31T23:59:59.9Z'],
  ])('orders %s before %s', (earlier, later) => {
    expect(compareInstants(earlier, later)).toBe(-1);
    expect(compareInstants(later, earlier)).toBe(1);
  });

  it.each([
    ['2026-03-01T10:00:00Z', '2026-03-01T10:00:00.000Z'],
    ['2026-03-01T10:00:00Z', '2026-03-01T12:00:00+02:00'],
    ['2026-03-01T10:00:00.5Z', '2026-03-01T10:00:00.500000Z'],
  ])('treats %s and %s as the same instant', (left, right) => {
    expect(compareInstants(left, right)).toBe(0);
  });

  it.each([
    '',
    '2026-03-01',
    '2026-03-01T10:00:00',
    '2026-02-30T10:00:00Z',
    '2026-03-01T24:00:00Z',
    'yesterday',
  ])('throws for %j', (text) => {
    expect(() => compareInstants(text, '2026-03-01T10:00:00Z')).toThrow(RangeError);
    expect(() => compareInstants('2026-03-01T10:00:00Z', text)).toThrow(RangeError);
  });

  it('agrees with the clock for every pair of dates', () => {
    const date = fc.date({
      min: new Date('0001-01-01T00:00:00Z'),
      max: new Date('9999-12-31T23:59:59Z'),
      noInvalidDate: true,
    });
    fc.assert(
      fc.property(date, date, (left, right) => {
        expect(compareInstants(left.toISOString(), right.toISOString())).toBe(
          Math.sign(left.getTime() - right.getTime()),
        );
      }),
    );
  });
});
