import { compareCatalogKeys } from '@baukit/localization-core';

import { germanCatalog } from './de';
import { englishCatalog } from './en';
{% if context.backend and context.auth_enabled %}import { englishActivity, germanActivity } from '../activity/copy';
import { englishPermissions, germanPermissions } from '../permissions/copy';
{% endif %}import { englishSettings, germanSettings } from '../settings/copy';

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
{% if context.backend and context.auth_enabled %}
it('has the same activity texts in German as in English', () => {
  expect(compareCatalogKeys(englishActivity, germanActivity)).toEqual({ missing: [], extra: [] });
});

it('has the same permission texts in German as in English', () => {
  expect(compareCatalogKeys(englishPermissions, germanPermissions)).toEqual({
    missing: [],
    extra: [],
  });
});
{% endif %}