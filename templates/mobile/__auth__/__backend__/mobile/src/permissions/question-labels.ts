import type { SupportedLocale } from '../localization/i18n';

/**
 * What an assistant or API token can ask, by the `kind` of the pending action in the backend. A kind
 * without a text here can only be rejected, because nobody can approve what the page cannot name.
 */
export const QUESTION_LABELS: Readonly<Record<string, Readonly<Record<SupportedLocale, string>>>> =
  {
    'item.delete': { en: 'Delete an item', de: 'Einen Eintrag löschen' },
  };
