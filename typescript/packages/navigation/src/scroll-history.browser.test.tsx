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

function shortenPage(): void {
  setPageHeight('');
  expect(app.window.document.documentElement.scrollHeight).toBeLessThan(1000);
}

const nextFrame = () => new Promise((resolve) => app.window.requestAnimationFrame(resolve));

const briefShortScreens: Record<string, () => void> = {
  'within one task': () => {
    shortenPage();
    setPageHeight(TALL);
  },
  'until the next task': () => {
    shortenPage();
    setTimeout(setPageHeight, 0, TALL);
  },
  'until the next frame callback': () => {
    setPageHeight('');
    app.window.requestAnimationFrame(() => {
      shortenPage();
      setPageHeight(TALL);
    });
  },
  'without a layout in between': () => {
    setPageHeight('');
    setPageHeight(TALL);
  },
};

it.each(Object.entries(briefShortScreens))(
  'returns to the position when the page is short %s',
  async (_, showBriefly) => {
    await reloadUntilSettled();
    showBriefly();
    await wait(300);
    expect(scrollY()).toBe(POSITION);
    showBriefly();
    await wait(300);
    expect(scrollY()).toBe(POSITION);
  },
);

it('keeps the position of a page that the user leaves right after a brief short screen', async () => {
  await reloadUntilSettled();
  shortenPage();
  setPageHeight(TALL);
  await push('/scroll/detail');
  app.window.history.back();
  await expectPage('/scroll/list');
  await expect.poll(scrollY).toBe(POSITION);
});

it('sees the scroll event of a shorter page at most one frame callback after the change', async () => {
  await reloadUntilSettled();
  app.window.dispatchEvent(new WheelEvent('wheel'));
  for (const showBriefly of Object.values(briefShortScreens).slice(0, 3)) {
    await scrollTo(700);
    await scrollTo(POSITION);
    await wait(100);
    const seen: string[] = [];
    const count = () => {
      seen.push('frame');
      if (seen.length < 10) app.window.requestAnimationFrame(count);
    };
    const observer = new MutationObserver(() => {
      if (seen.length === 0) app.window.requestAnimationFrame(count);
      seen.push('change');
    });
    observer.observe(app.window.document.body, { attributes: true });
    const onScroll = () => seen.push('scroll');
    app.window.addEventListener('scroll', onScroll);
    showBriefly();
    await wait(300);
    observer.disconnect();
    app.window.removeEventListener('scroll', onScroll);
    expect(seen[0]).toBe('change');
    const untilScroll = seen.slice(0, seen.indexOf('scroll'));
    expect(untilScroll.filter((step) => step === 'frame').length).toBeLessThanOrEqual(1);
    expect(scrollY()).toBe(0);
  }
});

const scrollsOfTheApp: Record<string, () => void> = {
  'scrollTo the top': () => {
    app.window.scrollTo(0, 0);
  },
  'scrollTo another position': () => {
    app.window.scrollTo(0, 200);
  },
  scrollIntoView: () => {
    app.window.document.querySelector('h1')?.scrollIntoView();
  },
  focus: () => {
    app.window.document.querySelector('h1')?.focus();
  },
  'a jump to an anchor': () => {
    app.window.location.hash = 'title';
  },
  'a jump to an anchor that replaces the entry': () => {
    app.window.location.replace(`${app.window.location.href}#title`);
  },
};

it.each(Object.entries(scrollsOfTheApp))(
  'does not undo %s, also after a change of the page',
  async (_, scrollByApp) => {
    await reloadUntilSettled();
    const title = app.window.document.querySelector('h1');
    title?.setAttribute('id', 'title');
    title?.setAttribute('tabindex', '-1');
    await wait(100);
    const { document } = app.window;
    scrollByApp();
    await wait(400);
    expect(app.window.document).toBe(document);
    const reached = scrollY();
    expect(reached).toBeLessThan(POSITION);
    shortenPage();
    setPageHeight(TALL);
    await wait(300);
    expect(scrollY()).toBe(0);
  },
);

it('keeps a scroll of the app down the page in the same moment as a change of the page', async () => {
  await reloadUntilSettled();
  app.window.document.body.append('More');
  app.window.scrollTo(0, POSITION + 300);
  await wait(400);
  expect(scrollY()).toBe(POSITION + 300);
});

it('puts the position before a scroll up right after a change of the page', async () => {
  await reloadUntilSettled();
  app.window.document.body.append('More');
  app.window.scrollTo(0, 0);
  await wait(400);
  expect(scrollY()).toBe(POSITION);
  await nextFrame();
  app.window.scrollTo(0, 0);
  await wait(400);
  expect(scrollY()).toBe(0);
});

/** Changes the DOM in every frame, as a progress bar does. */
function animatePage(): void {
  const bar = app.window.document.createElement('div');
  app.window.document.body.append(bar);
  let width = 0;
  const grow = () => {
    width = (width + 1) % 100;
    bar.style.width = `${String(width)}px`;
    app.window.requestAnimationFrame(grow);
  };
  grow();
}

it('lets a person drag the scrollbar while the page changes in every frame', async () => {
  await reloadUntilSettled();
  animatePage();
  await wait(100);
  const steps = 30;
  for (let step = 0; step < steps; step += 1) {
    app.window.scrollBy(0, -20);
    await nextFrame();
  }
  const reached = scrollY();
  expect(reached).toBeLessThan(POSITION - 20 * (steps / 2));
  await wait(400);
  expect(scrollY()).toBe(reached);
});

it('lets a person who scrolls in single leaps go after two returns', async () => {
  await reloadUntilSettled();
  animatePage();
  const reached: number[] = [];
  for (let leap = 0; leap < 3; leap += 1) {
    app.window.scrollTo(0, 100);
    await wait(400);
    reached.push(scrollY());
  }
  expect(reached).toEqual([POSITION, POSITION, 100]);
});
