import { screen } from '@testing-library/react-native';

import { initializeI18n } from '../localization/i18n';

type Tree = ReturnType<typeof screen.toJSON>;
type Element = Extract<NonNullable<Tree>, { readonly props: unknown }>;

const SPOKEN_PROPS = ['accessibilityLabel', 'accessibilityHint', 'placeholder'] as const;

function textsOf({ props, children }: Element): string[] {
  const shown = children.filter((part) => typeof part === 'string').join('');
  const spoken = SPOKEN_PROPS.map((name): unknown => props[name]).filter(
    (text) => typeof text === 'string',
  );
  const nested = children.flatMap((part) => (typeof part === 'string' ? [] : textsOf(part)));
  return [shown, ...spoken, ...nested];
}

function shownTexts(): string[] {
  const tree = screen.toJSON();
  const roots = tree === null ? [] : [tree].flat();
  return roots.flatMap((root) => (typeof root === 'string' ? [root] : textsOf(root)));
}

/**
 * The texts that a page shows or a screen reader speaks in German exactly as in English. Texts
 * without a small letter count as names, and `names` lists the others.
 */
export async function untranslated(
  renderPage: () => Promise<{ readonly unmount: () => unknown }>,
  names: readonly string[] = [],
): Promise<string[]> {
  const textsIn = async (language: 'de' | 'en'): Promise<string[]> => {
    await initializeI18n(language);
    const page = await renderPage();
    const texts = shownTexts();
    await page.unmount();
    return texts;
  };
  const english = new Set(await textsIn('en'));
  const german = await textsIn('de');
  return german.filter(
    (text) => english.has(text) && /\p{Ll}/u.test(text) && !names.includes(text),
  );
}
