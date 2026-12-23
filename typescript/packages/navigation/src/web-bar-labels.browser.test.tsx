import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, expect, it } from 'vitest';
import { page } from 'vitest/browser';
import { exampleTokens, toCssVariables } from '@baukit/ui-tokens';
import { AppNavigation, type NavigationIcon } from './web.js';
import stylesheet from './web.css?raw';

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });

const SMALLEST_LABEL = 11;
const LONG_LABELS = ['Calendar', 'Workouts', 'Check-in Notes', 'Awards', 'Measurements'];
const icon: NavigationIcon = () => <svg width="24" height="24" viewBox="0 0 24 24" />;

let root: Root | undefined;
let host: HTMLDivElement | undefined;
let styles: HTMLStyleElement | undefined;

afterEach(async () => {
  await act(() => {
    root?.unmount();
    return Promise.resolve();
  });
  host?.remove();
  styles?.remove();
});

async function openPage(width: number, textZoom: number): Promise<void> {
  await page.viewport(width, 568);
  styles = document.createElement('style');
  styles.textContent = `${toCssVariables(exampleTokens)} ${stylesheet} html{font-size:${String(textZoom * 100)}%} body{margin:0}`;
  document.head.append(styles);
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
}

async function renderBar(names: readonly string[], open: string) {
  await act(() => {
    root?.render(
      <AppNavigation
        label="Primary"
        collapseLabel="Collapse"
        expandLabel="Expand"
        closeLabel="Close"
        items={names.map((name) => ({ id: name, label: name, href: `/${name}`, icon }))}
        pathname={`/${open}`}
      />,
    );
    return Promise.resolve();
  });
  return Array.from(document.querySelectorAll<HTMLElement>('.bk-navigation-item'), (item) => {
    const label = item.querySelector<HTMLElement>('.bk-navigation-label');
    if (label === null) throw new Error('Label is missing');
    const { left, right, width } = item.getBoundingClientRect();
    return {
      left,
      right,
      width,
      fontSize: Number.parseFloat(getComputedStyle(label).fontSize),
      complete: label.scrollWidth <= label.clientWidth,
    };
  });
}

it.each([3, 4, 5].flatMap((count) => [320, 360, 411].map((width) => ({ count, width }))))(
  'keeps $count long entries inside a bar of $width pixels at double text size',
  async ({ count, width }) => {
    await openPage(width, 2);
    const names = LONG_LABELS.slice(0, count);
    const entries = await renderBar(names, 'Check-in Notes');
    expect(entries).toHaveLength(count);
    let previousRight = 0;
    for (const { left, right, fontSize } of entries) {
      expect(left).toBeGreaterThanOrEqual(previousRight - 0.1);
      expect(fontSize).toBeGreaterThanOrEqual(SMALLEST_LABEL);
      previousRight = right;
    }
    expect(previousRight).toBeLessThanOrEqual(width);
    expect(await renderBar(names, 'Calendar')).toEqual(entries);
  },
);

it.each([360, 411])(
  'shows four labels in full at %s pixels and double text size',
  async (width) => {
    await openPage(width, 2);
    const entries = await renderBar(LONG_LABELS.slice(0, 4), 'Check-in Notes');
    expect(entries.filter(({ complete }) => !complete)).toEqual([]);
  },
);

it('draws short labels at double size where they fit', async () => {
  await openPage(411, 2);
  const entries = await renderBar(['Home', 'Plan'], 'Home');
  expect(entries.map(({ fontSize }) => fontSize)).toEqual([22, 22]);
});

it('fits the labels again when the text size changes on the open page', async () => {
  await openPage(411, 1);
  const names = LONG_LABELS.slice(0, 4);
  const before = await renderBar(names, 'Calendar');
  document.documentElement.style.fontSize = '200%';
  try {
    await expect
      .poll(async () => (await renderBar(names, 'Calendar')).every(({ complete }) => complete))
      .toBe(true);
    const after = await renderBar(names, 'Calendar');
    expect(after[0]?.fontSize).toBeGreaterThan(before[0]?.fontSize ?? 0);
  } finally {
    document.documentElement.style.removeProperty('font-size');
  }
});

it('gives all entries the same width while their labels fit', async () => {
  await openPage(360, 1);
  const [home, progress] = await renderBar(['Home', 'Progress'], 'Home');
  expect(home?.width).toBeCloseTo(progress?.width ?? 0, 1);
});
