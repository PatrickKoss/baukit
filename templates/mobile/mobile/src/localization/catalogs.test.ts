import { compareCatalogKeys } from '@baukit/localization-core';

import { germanCatalog } from './de';
import { englishCatalog } from './en';
import { englishSettings, germanSettings } from '../settings/copy';

describe.each(['bootstrap', 'home', 'navigation', 'status'] as const)('%s catalog', (namespace) => {
  it('has the same keys in German as in English', () => {
    expect(compareCatalogKeys(englishCatalog[namespace], germanCatalog[namespace])).toEqual({
      missing: [],
      extra: [],
    });
  });
});

it('has the same settings texts in German as in English', () => {
  expect(compareCatalogKeys(englishSettings, germanSettings)).toEqual({ missing: [], extra: [] });
});
