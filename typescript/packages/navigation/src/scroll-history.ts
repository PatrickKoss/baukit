const STORAGE_KEY = 'baukit.scroll-history';
const RESTORE_LIMIT_MS = 5000;
const SETTLED_MS = 300;
const USER_INPUT = ['wheel', 'touchstart', 'pointerdown', 'keydown'] as const;

type Positions = Map<string, number>;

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
    if (Math.abs(browser.scrollY - top) > 1) {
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

function isAtBottom(browser: Window): boolean {
  const root = browser.document.documentElement;
  return browser.scrollY >= root.scrollHeight - root.clientHeight - 1;
}

/**
 * The position to keep when the page unloads. A page that reflows while it unloads can only pull the
 * position up to its new bottom, so there the position of the last scroll event wins.
 */
function unloadTop(browser: Window, scrolledTop: number): number {
  return isAtBottom(browser) ? Math.max(browser.scrollY, scrolledTop) : browser.scrollY;
}

function pageOf(entry: NavigationHistoryEntry | null): string {
  const { pathname, search } = new URL(entry?.url ?? 'about:blank');
  return pathname + search;
}

/**
 * Opens a new page at the top and returns to the old scroll position on Back and Forward. For apps
 * that write `history.pushState` themselves and scroll the window. Filters and other changes of the
 * same page belong into `history.replaceState`, which keeps the position. Returns the function that
 * stops it. In a browser without the Navigation API it does nothing and the browser decides.
 */
export function startScrollHistory(browser: Window = window): () => void {
  const navigation = (browser as Partial<Pick<Window, 'navigation'>>).navigation;
  if (navigation === undefined) return () => undefined;
  const storage = sessionStorageOf(browser);
  const positions = readPositions(storage, navigation);
  const listening = new AbortController();
  let restoring = new AbortController();
  let unfinishedTop: number | undefined;
  let openKey = navigation.currentEntry?.key;
  let scrolledTop = browser.scrollY;

  const savePosition = (top: number) => {
    if (openKey !== undefined) positions.set(openKey, unfinishedTop ?? top);
  };
  const moveTo = (top: number) => {
    restoring = new AbortController();
    unfinishedTop = top;
    restore(browser, top, restoring.signal, () => {
      unfinishedTop = undefined;
    });
  };
  const stopRestoring = () => {
    restoring.abort();
    unfinishedTop = undefined;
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
  };
  const onPageHide = () => {
    savePosition(unloadTop(browser, scrolledTop));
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
