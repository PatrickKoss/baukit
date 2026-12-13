import { englishCatalog } from '../../src/localization/en.ts';
import { noKeysOf } from './texts.ts';

/**
 * What `make ui-explore` checks while it clicks and types at random. This file belongs to the
 * product, the other files of this directory to the template. Export your own properties and
 * actions below, or list the names you want instead of `*`.
 */
export * from './properties.ts';

export const noTranslationKeys = noKeysOf(englishCatalog);
