import { describe, expect, it } from 'vitest';

import { deSync, enSync, esSync, refusedRowTexts } from './messages.js';

const UPDATE_TITLE = 'Some entries need an update';
const WAITING_TITLE = "Some entries can't be shown yet";

function titleFor(needsUpdate: number, waiting: number): string | undefined {
  const count = needsUpdate + waiting;
  return refusedRowTexts({ count, needsUpdate, waiting, byType: [] })?.title;
}

describe('the texts for refused rows', () => {
  it('asks for an update only when an update helps', () => {
    expect(titleFor(0, 0)).toBeUndefined();
    expect(titleFor(1, 0)).toBe(UPDATE_TITLE);
    expect(titleFor(0, 1)).toBe(WAITING_TITLE);
    expect(titleFor(1, 5)).toBe(UPDATE_TITLE);
  });

  it('has every text in German and Spanish', () => {
    for (const catalog of [deSync, esSync]) {
      expect(Object.keys(catalog)).toEqual(Object.keys(enSync));
      for (const [key, text] of Object.entries(catalog)) expect(text).not.toBe(key);
    }
  });
});
