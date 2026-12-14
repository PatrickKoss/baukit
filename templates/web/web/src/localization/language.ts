import { useSyncExternalStore } from 'react';

import { createDeviceValue } from '../device-value';
import { PRODUCT_NAME } from '../product';

export type Language = 'en' | 'de';
export type LanguageChoice = 'system' | Language;

export const LANGUAGE_NAMES: readonly { readonly value: Language; readonly label: string }[] = [
  { value: 'en', label: 'English' },
  { value: 'de', label: 'Deutsch' },
];

const STORAGE_KEY = `${PRODUCT_NAME}:language:v1`;

function storedChoice(): LanguageChoice {
  try {
    const stored = localStorage.getItem(STORAGE_KEY);
    return LANGUAGE_NAMES.find(({ value }) => value === stored)?.value ?? 'system';
  } catch {
    return 'system';
  }
}

export const languageChoice = createDeviceValue<LanguageChoice>(storedChoice(), (choice) => {
  try {
    localStorage.setItem(STORAGE_KEY, choice);
  } catch {
    // Blocked storage only costs the saved choice. The page still changes its language.
  }
});

/** The chosen language, or the browser's locale while the choice is `system`. */
export function currentLocale(): string {
  const choice = languageChoice.get();
  return choice === 'system' ? navigator.language : choice;
}

/** The catalog language for a locale. English stands in for every language without a catalog. */
export function catalogLanguage(locale: string = currentLocale()): Language {
  return locale.toLowerCase().split('-')[0] === 'de' ? 'de' : 'en';
}

/** Renders the caller again when the person picks another language. */
export function useLanguage(): Language {
  return catalogLanguage(useSyncExternalStore(languageChoice.subscribe, currentLocale));
}
