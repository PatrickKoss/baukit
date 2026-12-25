import { act } from '@testing-library/react';

import { languageChoice, type Language } from './localization/language';

const SPOKEN_ATTRIBUTES = ['aria-label', 'alt', 'placeholder', 'title'] as const;

function shownTexts(): string[] {
  return [...document.body.querySelectorAll('*')].flatMap((element) => {
    const own = [...element.childNodes].filter((node) => node.nodeType === Node.TEXT_NODE);
    const spoken = SPOKEN_ATTRIBUTES.map((name) => element.getAttribute(name) ?? '');
    return [
      own
        .map((node) => node.textContent)
        .join('')
        .trim(),
      ...spoken,
    ];
  });
}

/**
 * The texts of the rendered page that are the same in German as in English. Texts without a small
 * letter count as names, and `names` lists the others.
 */
export function untranslated(names: readonly string[] = []): string[] {
  const textsIn = (language: Language): string[] => {
    act(() => {
      languageChoice.set(language);
    });
    return shownTexts();
  };
  const english = new Set(textsIn('en'));
  const german = textsIn('de');
  act(() => {
    languageChoice.set('system');
  });
  return german.filter(
    (text) => english.has(text) && /\p{Ll}/u.test(text) && !names.includes(text),
  );
}
