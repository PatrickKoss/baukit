import { afterEach, beforeEach, expect, it } from 'vitest';

import { expectScreen, openFrame, type AppFrame } from './test-support/frame.js';

const POSITION = 1500;
let app: AppFrame;

const scrollY = () => Math.round(app.window.scrollY);
const isLoaded = () => app.window.document.body.scrollHeight > 2000;

async function expectPage(path: string): Promise<void> {
  await expectScreen(app, path, path);
  await expect.poll(isLoaded).toBe(true);
}

async function push(path: string): Promise<void> {
  app.window.dispatchEvent(new CustomEvent('app-navigate', { detail: path }));
  await expectPage(path.split(/[?#]/)[0] ?? path);
}

async function scrollTo(top: number): Promise<void> {
  app.window.scrollTo(0, top);
  await expect.poll(scrollY).toBe(top);
}

beforeEach(async () => {
  app = openFrame('/scroll/list');
  app.element.style.height = '400px';
  await expectPage('/scroll/list');
});

afterEach(() => {
  app.element.remove();
});

it('opens a new page at the top and returns to the position on Back and Forward', async () => {
  await scrollTo(POSITION);
  await push('/scroll/detail');
  expect(scrollY()).toBe(0);
  await scrollTo(700);

  app.window.history.back();
  await expectPage('/scroll/list');
  await expect.poll(scrollY).toBe(POSITION);

  app.window.history.forward();
  await expectPage('/scroll/detail');
  await expect.poll(scrollY).toBe(700);
});

it('keeps a scroll of the app right after it opened a page', async () => {
  await push('/scroll/detail');
  app.window.scrollTo(0, 300);
  await new Promise((resolve) => setTimeout(resolve, 400));
  expect(scrollY()).toBe(300);
});

it('returns to the position when the page was reloaded before Back', async () => {
  await scrollTo(POSITION);
  await push('/scroll/detail');
  await scrollTo(700);
  const before = app.window.document;
  app.window.location.reload();
  await expect.poll(() => app.window.document !== before).toBe(true);
  await expectPage('/scroll/detail');
  await expect.poll(scrollY).toBe(700);

  app.window.history.back();
  await expectPage('/scroll/list');
  await expect.poll(scrollY).toBe(POSITION);
});

it('returns to the position the user saw when the page reflows as it unloads', async () => {
  await push('/scroll/detail');
  const scrolled = new Promise((resolve) => {
    app.window.addEventListener('scroll', resolve, { once: true });
  });
  await scrollTo(700);
  await scrolled;
  app.window.addEventListener(
    'pagehide',
    () => {
      app.window.document.body.style.display = 'none';
    },
    { capture: true },
  );
  const before = app.window.document;
  app.window.location.reload();
  await expect.poll(() => app.window.document !== before).toBe(true);
  await expectPage('/scroll/detail');
  await expect.poll(scrollY).toBe(700);
});

it('keeps the position of a page that the user leaves before it scrolled back', async () => {
  await push('/scroll/detail');
  await scrollTo(700);
  const before = app.window.document;
  app.window.location.reload();
  await expect.poll(() => app.window.document !== before).toBe(true);
  await expectScreen(app, '/scroll/detail', '/scroll/detail');
  expect(isLoaded()).toBe(false);

  app.window.history.back();
  await expectPage('/scroll/list');
  app.window.history.forward();
  await expectPage('/scroll/detail');
  await expect.poll(scrollY).toBe(700);
});

it('keeps the position when only the hash changes or an entry is replaced', async () => {
  await scrollTo(POSITION);
  await push('/scroll/list#notes');
  expect(scrollY()).toBe(POSITION);
  app.window.history.replaceState(null, '', '/scroll/list?filter=open');
  expect(scrollY()).toBe(POSITION);
});

it('leaves the page alone when the user scrolls before it is loaded', async () => {
  await scrollTo(POSITION);
  await push('/scroll/detail');
  app.window.history.back();
  await expectScreen(app, '/scroll/list', '/scroll/list');
  app.window.dispatchEvent(new WheelEvent('wheel'));
  await expect.poll(isLoaded).toBe(true);
  await new Promise((resolve) => setTimeout(resolve, 200));
  expect(scrollY()).not.toBe(POSITION);
});
