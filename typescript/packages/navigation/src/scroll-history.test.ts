import { afterEach, expect, it } from 'vitest';

import { startScrollHistory } from './scroll-history.js';

const ENTRY_KEY = 'entry-1';
const VIEWPORT_HEIGHT = 900;

function setValue(target: object, name: string, value: unknown): void {
  Object.defineProperty(target, name, { value, configurable: true, writable: true });
}

function openPage(documentHeight: number): void {
  const navigation = Object.assign(new EventTarget(), {
    currentEntry: { key: ENTRY_KEY, url: 'https://app.test/journal' },
    entries: () => [{ key: ENTRY_KEY }],
  });
  setValue(window, 'navigation', navigation);
  setValue(window, 'scrollTo', () => undefined);
  setValue(window.document.documentElement, 'clientHeight', VIEWPORT_HEIGHT);
  setValue(window.document.documentElement, 'scrollHeight', documentHeight);
  setValue(window, 'scrollY', 0);
}

function scrollByUser(top: number): void {
  setValue(window, 'scrollY', top);
  window.dispatchEvent(new Event('scroll'));
}

function reflowWhileUnloading(documentHeight: number, top: number): void {
  setValue(window.document.documentElement, 'scrollHeight', documentHeight);
  setValue(window, 'scrollY', top);
  window.dispatchEvent(new Event('pagehide'));
}

function savedTop(): unknown {
  const saved: unknown = JSON.parse(sessionStorage.getItem('baukit.scroll-history') ?? '{}');
  return typeof saved === 'object' && saved !== null
    ? new Map(Object.entries(saved)).get(ENTRY_KEY)
    : undefined;
}

afterEach(() => {
  sessionStorage.clear();
});

it.each([
  { case: 'clamped at the bottom', height: 994, scrolled: 94, newHeight: 992, moved: 92 },
  { case: 'moved by scroll anchoring', height: 1077, scrolled: 150, newHeight: 1074, moved: 147 },
])('keeps the last scrolled position when a reflow at unload leaves it $case', (step) => {
  openPage(step.height);
  const stop = startScrollHistory(window);
  scrollByUser(step.scrolled);

  reflowWhileUnloading(step.newHeight, step.moved);

  expect(savedTop()).toBe(step.scrolled);
  stop();
});
