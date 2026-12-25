import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, expect, it } from 'vitest';
import { page } from 'vitest/browser';
import { exampleTokens, toCssVariables } from '@baukit/ui-tokens';

import { ICON_FONT } from './test-support/icon-font.js';
import { AppNavigation, type NavigationIcon } from './web.js';
import stylesheet from './web.css?raw';

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

const FONT = 'LateIcons';
const NAMES = ['Today', 'Library', 'Settings'];
const icon: NavigationIcon = ({ size }) => (
  <div data-testid="glyph" style={{ display: 'inline', fontFamily: FONT, fontSize: size }}>
    {'\uE000'}
  </div>
);

let root: Root | undefined;
let host: HTMLDivElement | undefined;
let styles: HTMLStyleElement | undefined;
let font: FontFace | undefined;

afterEach(async () => {
  await act(() => {
    root?.unmount();
    return Promise.resolve();
  });
  host?.remove();
  styles?.remove();
  if (font !== undefined) document.fonts.delete(font);
});

async function openPage(width: number): Promise<void> {
  await page.viewport(width, 720);
  styles = document.createElement('style');
  styles.textContent = `${toCssVariables(exampleTokens)} ${stylesheet} body{margin:0}`;
  document.head.append(styles);
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  await act(() => {
    root?.render(
      <AppNavigation
        label="Primary"
        collapseLabel="Collapse"
        expandLabel="Expand"
        closeLabel="Close"
        items={NAMES.map((name) => ({
          id: name,
          label: name,
          href: `/${name}`,
          icon,
          children: [{ id: `${name}-all`, label: `All of ${name}`, href: `/${name}/all`, icon }],
        }))}
        pathname="/Library/all"
      />,
    );
    return Promise.resolve();
  });
}

async function receiveFont(): Promise<void> {
  font = new FontFace(FONT, ICON_FONT);
  document.fonts.add(await font.load());
  await document.fonts.ready;
}

const heights = (selector: string) =>
  Array.from(
    document.querySelectorAll(selector),
    (element) => element.getBoundingClientRect().height,
  );

const glyphWidth = () => {
  const glyph = page.getByTestId('glyph').first().element();
  return glyph.getBoundingClientRect().width;
};

it.each([
  { layout: 'bar', width: 320 },
  { layout: 'rail', width: 1280 },
])('keeps the height of the $layout when the icon font arrives late', async ({ width }) => {
  await openPage(width);
  const before = {
    navigation: heights('.bk-navigation'),
    items: heights('.bk-navigation-item'),
  };
  expect(before.items.length).toBeGreaterThanOrEqual(NAMES.length);
  const fallbackWidth = glyphWidth();
  await receiveFont();
  await expect.poll(glyphWidth).toBe(24);
  expect(fallbackWidth).not.toBe(24);
  expect({
    navigation: heights('.bk-navigation'),
    items: heights('.bk-navigation-item'),
  }).toEqual(before);
});
