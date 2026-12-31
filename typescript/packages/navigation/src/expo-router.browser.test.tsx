import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import {
  expectScreen,
  expectStarted,
  loadOtherSite,
  note,
  openFrame,
  press,
  writeNote,
  type AppFrame,
} from './test-support/frame.js';

let app: AppFrame;

const screens = {
  '/': 'Today',
  '/library': 'Library',
  '/library/7': 'Item 7',
  '/library/8': 'Item 8',
  '/orders': 'Orders',
  '/orders/history': 'Order history',
  '/orders/receipt': 'Receipt',
  '/orders/gift': 'Gift',
  '/plans': 'Plans',
  '/settings': 'Settings',
  '/help': 'Help',
} as const;
type Path = keyof typeof screens;

async function startAt(url: string, name: string, path: Path): Promise<void> {
  app = openFrame(url);
  await expectStarted(app, name, path);
  ({ navigation } = app.window);
}

async function start(path: Path): Promise<void> {
  await startAt(path, screens[path], path);
}

async function act(control: string, path: Path): Promise<void> {
  press(app, control);
  await expectScreen(app, screens[path], path);
}

async function browserBack(path: Path): Promise<void> {
  app.window.history.back();
  await expectScreen(app, screens[path], path);
}

async function browserForward(path: Path): Promise<void> {
  app.window.history.forward();
  await expectScreen(app, screens[path], path);
}

let navigation: Navigation;

const entry = () => navigation.currentEntry?.index;

function withoutNavigationApi(): void {
  Object.defineProperty(app.window, 'navigation', { value: undefined });
}

const settle = () => new Promise((resolve) => setTimeout(resolve, 300));

afterEach(() => {
  app.element.remove();
});

describe('a visit of four screens', () => {
  beforeEach(async () => {
    await start('/');
    await act('Open /library', '/library');
    await act('Open /', '/');
    await act('Open /plans', '/plans');
  });

  it('walks back through the tabs the user saw after a replace on the third tab', async () => {
    await act('Replace with /library', '/library');
    await browserBack('/');
    await browserBack('/library');
    await browserBack('/');
  });

  it('takes the Back button of the app through the same screens', async () => {
    await act('Replace with /library', '/library');
    await act('Back', '/');
    await act('Back', '/library');
    await act('Back', '/');
  });

  it('goes forward again after Back and a replace', async () => {
    await browserBack('/');
    await browserBack('/library');
    await act('Replace with /library/7', '/library/7');
    await browserForward('/');
    await browserForward('/plans');
    await browserBack('/');
    await browserBack('/library/7');
  });

  it('does not show a screen twice after a replace with the screen before it', async () => {
    await act('Replace with /', '/');
    await browserBack('/library');
  });
});

describe('a replace after a cold start in a section with a stack', () => {
  it('leaves no second entry when the user returns to the first screen', async () => {
    await start('/library');
    writeNote(app, 'kept');
    await act('Open /orders/gift', '/orders/gift');
    await act('Up', '/library');
    expect(note(app)).toBe('kept');
    await act('Back', '/');
  });

  it('returns to the screen that the stack of the section still holds', async () => {
    await start('/library/7');
    await act('Open /plans', '/plans');
    await act('Replace with /library/8', '/library/8');
    await act('Back', '/library/7');
    await act('Back', '/library');
  });

  it('returns to the first screen with its own parameters after a screen in between', async () => {
    await start('/library');
    await act('Open /plans', '/plans');
    await act('Open /', '/');
    press(app, 'Replace with /library?filter=open');
    await expectScreen(app, 'Library open', '/library');
    await browserBack('/plans');
    await browserBack('/library');
    expect(app.window.location.search).toBe('');
  });

  it('returns to the first screen with its own parameters after opening the section again', async () => {
    await startAt('/library?filter=open', 'Library open', '/library');
    await act('Open /plans', '/plans');
    await act('Open /library', '/library');
    expect(app.window.location.search).toBe('');
    await browserBack('/plans');
    app.window.history.back();
    await expectScreen(app, 'Library open', '/library');
    expect(app.window.location.search).toBe('?filter=open');
  });
});

describe('a replace that opens a section again', () => {
  it('leaves the browser on the entry before when another replace leads away', async () => {
    await start('/library/7');
    await act('Open /plans', '/plans');
    await act('Replace with /library/8', '/library/8');
    await act('Replace with /', '/');
    await browserBack('/library/7');
  });

  it('keeps the entry of another screen of the same section', async () => {
    await start('/library/7');
    await act('Open /plans', '/plans');
    await act('Replace with /library/8', '/library/8');
    await browserBack('/library/7');
  });

  it('leaves no entry for a screen that got its earlier parameters again', async () => {
    await startAt('/plans?q=1', 'Plans q1', '/plans');
    await act('Open /', '/');
    await act('Replace with /plans', '/plans');
    press(app, 'Filter q=1');
    await expectScreen(app, 'Plans q1', '/plans');
    await expect.poll(entry).toBe(0);
  });

  it('leaves no entry for a screen that opened again in place', async () => {
    await startAt('/plans?q=1', 'Plans q1', '/plans');
    await act('Open /', '/');
    await act('Replace with /plans', '/plans');
    press(app, 'Open /plans?q=1');
    await expectScreen(app, 'Plans q1', '/plans');
    await expect.poll(entry).toBe(0);
    await act('Back', '/');
  });
});

describe('Back to the first page of a visit', () => {
  it('keeps the screen of a deep link with its input', async () => {
    await start('/library/7');
    writeNote(app, 'half written');
    await act('Open /plans', '/plans');
    writeNote(app, 'on the plan');
    await browserBack('/library/7');
    expect(note(app)).toBe('half written');
    await browserForward('/plans');
    expect(note(app)).toBe('on the plan');
  });

  it('opens the right screen when the page was reloaded in between', async () => {
    await start('/library/7');
    await act('Open /plans', '/plans');
    app.window.location.reload();
    await settle();
    await expectScreen(app, 'Plans', '/plans');
    await act('Back', '/library/7');
  });
});

describe('the root layout', () => {
  const appStarts = (): unknown => Reflect.get(app.window, 'appStarts');

  async function reload(path: Path): Promise<void> {
    app.window.location.reload();
    await settle();
    await expectStarted(app, screens[path], path);
    ({ navigation } = app.window);
  }

  it('starts once on browser Back without a reload', async () => {
    await start('/library/7');
    await act('Open /plans', '/plans');
    await browserBack('/library/7');
    await settle();
    expect(appStarts()).toBe(1);
  });

  it('stays when browser Back and Forward cross a reload', async () => {
    await start('/library/7');
    await act('Open /settings', '/settings');
    await act('Open /plans', '/plans');
    await reload('/plans');
    await browserBack('/settings');
    await browserBack('/library/7');
    await browserForward('/settings');
    await browserForward('/plans');
    await settle();
    expect(appStarts()).toBe(1);
    expect(entry()).toBe(2);
  });

  it('keeps the entries of a visit that goes on after Back across a reload', async () => {
    await start('/library/7');
    await act('Open /plans', '/plans');
    await reload('/plans');
    await browserBack('/library/7');
    await act('Open /orders', '/orders');
    writeNote(app, 'kept');
    await act('Open /plans', '/plans');
    await browserBack('/orders');
    expect(note(app)).toBe('kept');
    await browserBack('/library/7');
    expect(appStarts()).toBe(1);
  });
});

describe('useGoBack', () => {
  it('opens the parent after a cold deep link and stays in the app', async () => {
    await start('/library/7');
    await act('Back', '/library');
  });

  it('opens the fallback on a screen above the tabs', async () => {
    await start('/settings');
    await act('Back', '/');
  });

  it('stays in the app when another site is behind it', async () => {
    app = openFrame('/');
    await loadOtherSite(app);
    app.element.src = '/library/7';
    await expectScreen(app, 'Item 7', '/library/7');
    await act('Back', '/library');
  });

  it('opens the fallback after Back left only a forward entry', async () => {
    await start('/library/7');
    await act('Open /plans', '/plans');
    await browserBack('/library/7');
    await act('Back', '/library');
  });

  it('returns to the screen that linked here, also across sections', async () => {
    await start('/plans');
    await act('Open /library/8', '/library/8');
    await act('Back', '/plans');
  });
});

describe('useGoBack in a browser without the Navigation API', () => {
  it('opens another screen with each press after a replace opened the section again', async () => {
    await start('/library/7');
    withoutNavigationApi();
    await act('Open /plans', '/plans');
    await act('Replace with /library/8', '/library/8');
    await act('Back', '/library/7');
    await act('Back', '/library');
    await act('Back', '/');
  });

  it('skips the entry of a screen that the stack showed already', async () => {
    await start('/');
    await act('Open /library/7', '/library/7');
    await act('Open /plans', '/plans');
    await act('Replace with /library/8', '/library/8');
    withoutNavigationApi();
    await act('Back', '/library/7');
    await act('Back', '/');
    await expect.poll(entry).toBe(0);
  });

  it('returns to the section as the user left it when another replace led away', async () => {
    await start('/library/7');
    withoutNavigationApi();
    await act('Open /plans', '/plans');
    await act('Replace with /library/8', '/library/8');
    await act('Replace with /', '/');
    await act('Back', '/library/8');
    await act('Back', '/library/7');
    await act('Back', '/library');
  });
});

describe('useGoUp', () => {
  it('pops to the list when the section reopened on a detail screen', async () => {
    await start('/');
    await act('Open /library', '/library');
    writeNote(app, 'kept');
    await act('Open /library/7', '/library/7');
    await act('Section index', '/');
    await act('Section library', '/library/7');
    await act('Back', '/');
    await act('Section library', '/library/7');
    await act('Up', '/library');
    expect(note(app)).toBe('kept');
  });

  it('opens the destination after a cold deep link and stays in the app', async () => {
    await start('/library/7');
    await act('Up', '/library');
  });

  it('opens the destination instead of the screen that linked here', async () => {
    await start('/plans');
    await act('Open /library/8', '/library/8');
    await act('Up', '/library');
  });

  it('leaves a screen above the tabs for its destination', async () => {
    await start('/');
    await act('Open /library', '/library');
    await act('Open /settings', '/settings');
    await act('Up', '/');
  });

  it('leaves a screen above the tabs for a section as the user left it', async () => {
    await start('/library');
    writeNote(app, 'kept');
    await act('Open /plans', '/plans');
    await act('Open /help', '/help');
    await act('Up', '/library');
    expect(note(app)).toBe('kept');
  });
});

describe('useGoUp on a screen of the tabs without a stack of its own', () => {
  it('opens the destination after a cold deep link', async () => {
    await start('/orders/history');
    const entries = app.window.history.length;
    await act('Up', '/orders');
    expect(app.window.history.length).toBe(entries);
  });

  it('returns to the list as the user left it', async () => {
    await start('/');
    await act('Open /orders', '/orders');
    writeNote(app, 'kept');
    await act('Open /orders/history', '/orders/history');
    await act('Up', '/orders');
    expect(note(app)).toBe('kept');
    await browserBack('/');
  });

  it('replaces the screen when another tab linked to it', async () => {
    await start('/plans');
    await act('Open /orders/history', '/orders/history');
    await act('Up', '/orders');
    await browserBack('/plans');
  });

  it('opens the destination when the stack around the tabs has a screen below', async () => {
    await start('/settings');
    await act('Open /orders/history', '/orders/history');
    await act('Up', '/orders');
    await browserBack('/settings');
  });

  it('opens a destination with parameters', async () => {
    await start('/plans');
    await act('Open /orders/receipt', '/orders/receipt');
    press(app, 'Up');
    await expectScreen(app, 'Orders open', '/orders');
    expect(app.window.location.search).toBe('?filter=open');
    await browserBack('/plans');
  });

  it('opens the destination above the screen where the user left another section', async () => {
    await start('/library/7');
    await act('Open /orders/gift', '/orders/gift');
    await act('Up', '/library');
    await browserBack('/library/7');
  });
});

describe('pressSection', () => {
  it('opens a section as the user left it, and its first screen on a second press', async () => {
    await start('/');
    await act('Open /library', '/library');
    await act('Open /library/7', '/library/7');
    writeNote(app, 'kept');
    await act('Section index', '/');
    await act('Section library', '/library/7');
    expect(note(app)).toBe('kept');

    const entries = app.window.navigation.entries().length;
    await act('Section library', '/library');
    expect(app.window.navigation.entries().length).toBeLessThanOrEqual(entries);
  });
});
