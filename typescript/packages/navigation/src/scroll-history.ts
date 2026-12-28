const STORAGE_KEY = 'baukit.scroll-history';
const RESTORE_LIMIT_MS = 5000;
const SETTLED_MS = 300;
const USER_INPUT = ['wheel', 'touchstart', 'pointerdown', 'keydown'] as const;

type Positions = Map<string, number>;
type RestoreState = 'none' | 'moving' | 'settled' | 'waiting';

function sessionStorageOf(browser: Window): Storage | undefined {
  try {
    return browser.sessionStorage;
  } catch {
    return undefined;
  }
}

/** The saved positions of the entries that the browser still has. */
function readPositions(storage: Storage | undefined, navigation: Navigation): Positions {
  const saved: unknown = JSON.parse(storage?.getItem(STORAGE_KEY) ?? '{}');
  const live = new Set(navigation.entries().map(({ key }) => key));
  const entries = typeof saved === 'object' && saved !== null ? Object.entries(saved) : [];
  return new Map(
    entries.filter(
      (entry): entry is [string, number] => live.has(entry[0]) && typeof entry[1] === 'number',
    ),
  );
}

/**
 * Scrolls to `top` in every frame until the page has stayed there for a moment. The app replaces the
 * old page and loads the new one in that time, and both can move the position. Calls `onEnd` when it
 * stops on its own.
 */
function restore(browser: Window, top: number, signal: AbortSignal, onEnd: () => void): void {
  const started = browser.performance.now();
  let lastMoved = started;
  const attempt = () => {
    if (signal.aborted) return;
    const now = browser.performance.now();
    if (!isAt(browser, top)) {
      browser.scrollTo({ top, behavior: 'instant' });
      lastMoved = now;
    }
    if (now - lastMoved < SETTLED_MS && now - started < RESTORE_LIMIT_MS) {
      browser.requestAnimationFrame(attempt);
    } else {
      onEnd();
    }
  };
  attempt();
}

const isAt = (browser: Window, top: number) => Math.abs(browser.scrollY - top) <= 1;

function isTooShortFor(browser: Window, top: number): boolean {
  const { scrollHeight, clientHeight } = browser.document.documentElement;
  return scrollHeight - clientHeight < top - 1;
}

/**
 * Calls `onResize` after a layout that changed the height of the page. The app usually sits in a child
 * of the body, which also grows when the app gives the body itself a fixed height.
 */
function watchPageHeight(browser: Window, onResize: () => void): () => void {
  const observer = new ResizeObserver(onResize);
  for (const element of browser.document.querySelectorAll('html, body, body > *')) {
    observer.observe(element);
  }
  return () => {
    observer.disconnect();
  };
}

function pageOf(entry: NavigationHistoryEntry | null): string {
  const { pathname, search } = new URL(entry?.url ?? 'about:blank');
  return pathname + search;
}

/**
 * Opens a new page at the top and returns to the old scroll position on Back and Forward. For apps
 * that write `history.pushState` themselves and scroll the window. Filters and other changes of the
 * same page belong into `history.replaceState`, which keeps the position. A restored position comes back
 * when a shorter screen moved it, until the user acts or the app scrolls. Returns the function that stops
 * it. In a browser without the Navigation API it does nothing and the browser decides.
 */
export function startScrollHistory(browser: Window = window): () => void {
  const navigation = (browser as Partial<Pick<Window, 'navigation'>>).navigation;
  if (navigation === undefined) return () => undefined;
  const storage = sessionStorageOf(browser);
  const positions = readPositions(storage, navigation);
  const listening = new AbortController();
  let restoring = new AbortController();
  let state: RestoreState = 'none';
  let wantedTop = 0;
  let stopWatching: () => void = () => undefined;
  let openKey = navigation.currentEntry?.key;
  let scrolledTop = browser.scrollY;

  const savePosition = (top: number) => {
    if (openKey === undefined) return;
    const isLost =
      state === 'moving' ||
      state === 'waiting' ||
      (state === 'settled' && isTooShortFor(browser, wantedTop));
    positions.set(openKey, isLost ? wantedTop : top);
  };
  const stopRestoring = () => {
    restoring.abort();
    stopWatching();
    state = 'none';
  };
  const startRestoring = () => {
    restoring = new AbortController();
    state = 'moving';
    restore(browser, wantedTop, restoring.signal, () => {
      if (isAt(browser, wantedTop)) state = 'settled';
      else if (isTooShortFor(browser, wantedTop)) state = 'waiting';
      else stopRestoring();
    });
  };
  const onResize = () => {
    const isTooShort = isTooShortFor(browser, wantedTop);
    if (state === (isTooShort ? 'settled' : 'waiting')) startRestoring();
  };
  const moveTo = (top: number) => {
    wantedTop = top;
    stopWatching = watchPageHeight(browser, onResize);
    startRestoring();
  };
  const onEntryChange = ({ navigationType, from }: NavigationCurrentEntryChangeEvent) => {
    const entry = navigation.currentEntry;
    if (navigationType !== 'push' && navigationType !== 'traverse') return;
    savePosition(browser.scrollY);
    stopRestoring();
    openKey = entry?.key;
    if (navigationType === 'traverse') moveTo(positions.get(openKey ?? '') ?? 0);
    else if (pageOf(entry) !== pageOf(from)) browser.scrollTo({ top: 0, behavior: 'instant' });
  };
  const onScroll = () => {
    scrolledTop = browser.scrollY;
    if (state !== 'settled' || isAt(browser, wantedTop)) return;
    if (isTooShortFor(browser, wantedTop)) startRestoring();
    else stopRestoring();
  };
  const onPageHide = () => {
    savePosition(scrolledTop);
    storage?.setItem(STORAGE_KEY, JSON.stringify(Object.fromEntries(positions)));
  };

  const { signal } = listening;
  navigation.addEventListener('currententrychange', onEntryChange, { signal });
  browser.addEventListener('scroll', onScroll, { signal, passive: true });
  browser.addEventListener('pagehide', onPageHide, { signal });
  for (const input of USER_INPUT) {
    browser.addEventListener(input, stopRestoring, { signal, passive: true, capture: true });
  }
  const browserSetting = browser.history.scrollRestoration;
  browser.history.scrollRestoration = 'manual';
  const reloadedAt = positions.get(openKey ?? '');
  if (reloadedAt !== undefined) moveTo(reloadedAt);
  return () => {
    listening.abort();
    stopRestoring();
    browser.history.scrollRestoration = browserSetting;
  };
}
