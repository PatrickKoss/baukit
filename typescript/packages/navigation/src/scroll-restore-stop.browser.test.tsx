import { afterEach, expect, it } from 'vitest';

import { stopScrollRestore } from './scroll-history.js';
import { expectScreen, openFrame, type AppFrame } from './test-support/frame.js';

const POSITION = 1500;
const HELD_MS = 500;
const LIMIT_MS = 5000;

let app: AppFrame;

const scrollY = () => Math.round(app.window.scrollY);
const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

/** Reloads the page at `POSITION`. The page itself is tall from the start. */
async function reloadScrolled(path: string, screen: string): Promise<void> {
  app = openFrame(path);
  app.element.style.height = '400px';
  await expectScreen(app, screen, '/wizard/start');
  await wait(100);
  app.window.scrollTo(0, POSITION);
  await wait(100);
  expect(scrollY()).toBe(POSITION);
  const before = app.window.document;
  app.window.location.reload();
  await expect.poll(() => app.window.document !== before).toBe(true);
  await expectScreen(app, screen, '/wizard/start');
}

afterEach(() => {
  app.element.remove();
});

it.each([
  { mount: 0, stop: 'wizard', top: 0 },
  { mount: 1000, stop: 'wizard', top: 0 },
  { mount: 0, stop: 'never', top: POSITION },
  { mount: 1000, stop: 'never', top: POSITION },
  { mount: 0, stop: 'early', top: POSITION },
])(
  'opens a wizard at $top after a reload, mount after $mount ms, stop $stop',
  async ({ mount, stop, top }) => {
    await reloadScrolled(`/wizard/start?mount=${String(mount)}&stop=${stop}`, 'Wizard');
    await wait(HELD_MS);
    expect(scrollY()).toBe(top);

    app.window.dispatchEvent(new CustomEvent('app-navigate', { detail: '/wizard/next' }));
    await expectScreen(app, 'Page', '/wizard/next');
    app.window.history.back();
    await expectScreen(app, 'Page', '/wizard/start');
    await wait(HELD_MS);
    expect(scrollY()).toBe(top);
  },
);

it.each([
  { stops: true, top: 0 },
  { stops: false, top: POSITION },
])(
  'opens at $top when a page grows after the time limit, stopped before: $stops',
  async ({ stops, top }) => {
    await reloadScrolled('/wizard/start?mount=60000', 'Page');
    await expect.poll(scrollY).toBe(POSITION);
    await wait(HELD_MS);
    const { style } = app.window.document.body;
    style.height = '';
    await wait(LIMIT_MS + HELD_MS);

    if (stops) stopScrollRestore(app.window);
    style.height = '4000px';
    await wait(HELD_MS);
    expect(scrollY()).toBe(top);
  },
);
