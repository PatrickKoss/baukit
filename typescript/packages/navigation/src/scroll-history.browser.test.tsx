import { afterEach, beforeEach, expect, it } from 'vitest';

import { expectScreen, openFrame, type AppFrame } from './test-support/frame.js';

const POSITION = 1500;
let app: AppFrame;

const TALL = '4000px';
const LIMIT_PASSED_MS = 6000;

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
  const scrolled = new Promise((resolve) => {
    app.window.addEventListener('scroll', resolve, { once: true });
  });
  app.window.scrollTo(0, top);
  await scrolled;
  expect(scrollY()).toBe(top);
}

const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

function setPageHeight(height: string): void {
  app.window.document.body.style.height = height;
}

function skipTime(ms: number): void {
  const { performance } = app.window;
  const now = performance.now.bind(performance);
  performance.now = () => now() + ms;
}

async function reload(): Promise<void> {
  const before = app.window.document;
  app.window.location.reload();
  await expect.poll(() => app.window.document !== before).toBe(true);
}

/** Reloads the list at `POSITION` and waits until the restored position counts as settled. */
async function reloadUntilSettled(): Promise<void> {
  await scrollTo(POSITION);
  await reload();
  await expectPage('/scroll/list');
  await expect.poll(scrollY).toBe(POSITION);
  await wait(500);
}

/** Shows a page as high as the window until the browser has moved the position to the top. */
async function showShortScreen(): Promise<void> {
  setPageHeight('');
  await expect.poll(() => app.window.document.documentElement.scrollHeight).toBeLessThan(1000);
  await wait(100);
}

/** Shows the short screen for one frame, so its scroll event comes when the page is tall again. */
function showShortScreenForOneFrame(): Promise<void> {
  return new Promise((resolve) => {
    app.window.requestAnimationFrame(() => {
      setPageHeight('');
      const { port1, port2 } = new MessageChannel();
      port1.onmessage = () => {
        setPageHeight(TALL);
        resolve();
      };
      port2.postMessage(null);
    });
  });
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
  await scrollTo(700);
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

it('returns to the position when a short screen follows a settled one', async () => {
  await reloadUntilSettled();
  for (let screen = 0; screen < 2; screen += 1) {
    await showShortScreen();
    setPageHeight(TALL);
    await expect.poll(scrollY).toBe(POSITION);
    await wait(500);
  }
  expect(scrollY()).toBe(POSITION);
});

it('returns to the position when the short screen comes late and lasts one frame', async () => {
  await reloadUntilSettled();
  skipTime(LIMIT_PASSED_MS);
  await showShortScreenForOneFrame();
  await expect.poll(scrollY).toBe(POSITION);
  await wait(500);
  expect(scrollY()).toBe(POSITION);
});

it('waits for the page without a frame loop when it stays short', async () => {
  await reloadUntilSettled();
  await showShortScreen();
  skipTime(LIMIT_PASSED_MS);
  await wait(100);
  let frames = 0;
  const requestFrame = app.window.requestAnimationFrame.bind(app.window);
  app.window.requestAnimationFrame = (callback) => {
    frames += 1;
    return requestFrame(callback);
  };
  await wait(300);
  expect(frames).toBe(0);
  expect(scrollY()).toBe(0);

  setPageHeight(TALL);
  await expect.poll(scrollY).toBe(POSITION);
});

it('keeps the position of a page that the user leaves during a short screen', async () => {
  await reloadUntilSettled();
  await showShortScreen();
  await push('/scroll/detail');
  app.window.history.back();
  await expectPage('/scroll/list');
  await expect.poll(scrollY).toBe(POSITION);
  await wait(500);

  await showShortScreen();
  await reload();
  await expectPage('/scroll/list');
  await expect.poll(scrollY).toBe(POSITION);
});

it('keeps a scroll of the app on a page that is tall enough', async () => {
  await reloadUntilSettled();
  await scrollTo(200);
  await wait(200);
  expect(scrollY()).toBe(200);
  await showShortScreen();
  setPageHeight(TALL);
  await wait(200);
  expect(scrollY()).toBe(0);
});

it('leaves the page alone when the user acts during a short screen', async () => {
  await reloadUntilSettled();
  await showShortScreen();
  app.window.dispatchEvent(new WheelEvent('wheel'));
  setPageHeight(TALL);
  await wait(300);
  expect(scrollY()).toBe(0);
});

it('settles at a fractional position of a zoomed page', async () => {
  app.window.document.documentElement.style.zoom = '1.1';
  setPageHeight('1000.4px');
  app.window.scrollTo(0, 99_999);
  await wait(100);
  const bottom = app.window.scrollY;
  await reload();
  app.window.document.documentElement.style.zoom = '1.1';
  await expectPage('/scroll/list');
  await expect.poll(() => Math.abs(app.window.scrollY - bottom)).toBeLessThanOrEqual(1);
  setPageHeight('1000.4px');
  await wait(500);
  await showShortScreen();
  setPageHeight('1000.4px');
  await expect.poll(() => Math.abs(app.window.scrollY - bottom)).toBeLessThanOrEqual(1);
});

it('returns to the position when the page takes longer than the limit to load', async () => {
  await scrollTo(POSITION);
  await reload();
  await expectScreen(app, '/scroll/list', '/scroll/list');
  const loading = app.window.document.createElement('style');
  loading.textContent = 'body { height: auto !important; }';
  app.window.document.head.append(loading);
  await wait(200);
  skipTime(LIMIT_PASSED_MS);
  await wait(200);
  expect(scrollY()).toBe(0);

  loading.remove();
  await expect.poll(scrollY).toBe(POSITION);
});
