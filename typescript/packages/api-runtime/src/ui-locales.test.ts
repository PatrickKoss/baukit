import { describe, expect, it } from 'vitest';

import { uiLocales } from './ui-locales.js';

describe('uiLocales', () => {
  it.each(['de', 'pt-BR', 'zh-Hant-TW', 'de-AT de en'])('sends %s', (tags) => {
    expect(uiLocales(() => ` ${tags} `)).toBe(tags);
  });

  it.each(['', ' ', 'de_DE', 'de,en', 'C', 'de&prompt=none', `de${'-abcdefgh'.repeat(20)}`])(
    'sends nothing for %j',
    (value) => {
      expect(uiLocales(() => value)).toBeUndefined();
    },
  );

  it('sends nothing without a language and when the function throws', () => {
    expect(uiLocales(undefined)).toBeUndefined();
    expect(uiLocales(() => undefined)).toBeUndefined();
    expect(
      uiLocales(() => {
        throw new Error('the catalogs are not loaded');
      }),
    ).toBeUndefined();
  });
});
