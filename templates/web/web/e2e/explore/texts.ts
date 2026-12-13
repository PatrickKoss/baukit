import { always, type Formula } from '@antithesishq/bombadil';
import { extract, type State } from '@antithesishq/bombadil/browser';

/** The texts a user can see, one per text node. Typed input is not part of it. */
export function visibleTexts({ document }: State): string[] {
  const texts: string[] = [];
  const walker = document.createTreeWalker(document, NodeFilter.SHOW_TEXT);
  while (walker.nextNode() !== null) {
    const text = walker.currentNode.textContent?.trim() ?? '';
    if (text !== '' && walker.currentNode.parentElement?.checkVisibility() === true) {
      texts.push(text);
    }
  }
  return texts;
}

function dottedKeys(catalog: object, prefix = ''): string[] {
  return Object.entries(catalog).flatMap(([key, value]: [string, unknown]) =>
    typeof value === 'object' && value !== null
      ? dottedKeys(value, `${prefix}${key}.`)
      : [`${prefix}${key}`],
  );
}

/** No text is the key of a translation. One-word keys are left out, since they are also words. */
export function noKeysOf(catalog: object): Formula {
  const keys = new Set(dottedKeys(catalog).filter((key) => key.includes('.')));
  const shownKeys = extract((state) => visibleTexts(state).filter((text) => keys.has(text)));
  return always(() => shownKeys.current.length === 0);
}
