const STORAGE_KEY = 'baukit.scroll-history';
const RESTORE_LIMIT_MS = 5000;
const SETTLED_MS = 300;
const FRAMES_UNTIL_SCROLL_EVENT = 2;
const GUESSES_PER_VISIT = 2;
const STOP_RESTORE_EVENT = 'baukit-stop-scroll-restore';
const USER_INPUT = ['wheel', 'touchstart', 'pointerdown', 'keydown'] as const;

type Positions = Map<string, number>;
interface PageWatch {
  readonly hasDomChanged: () => boolean;
  readonly stop: () => void;
}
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

/**
 * Tells whether the DOM changed so recently that a scroll event can still come from that change. The
 * browser moves the position in the layout after a change, at the latest in the next frame, and sends the
 * event at the start of the frame after that. The page can be tall again by then, so its height at the time
 * of the event says nothing. The events of such a move and of `scrollTo` are the same.
 */
function watchDomChanges(browser: Window): PageWatch {
  let framesLeft = 0;
  const countFrame = () => {
    framesLeft -= 1;
    if (framesLeft > 0) browser.requestAnimationFrame(countFrame);
  };
  const observer = new MutationObserver(() => {
    if (framesLeft === 0) browser.requestAnimationFrame(countFrame);
    framesLeft = FRAMES_UNTIL_SCROLL_EVENT;
  });
  observer.observe(browser.document, {
    attributes: true,
    characterData: true,
    childList: true,
    subtree: true,
  });
  return {
    hasDomChanged: () => framesLeft > 0 || observer.takeRecords().length > 0,
    stop: () => {
      observer.disconnect();
    },
  };
}

function watchPage(browser: Window, onResize: () => void): PageWatch {
  const stopWatchingHeight = watchPageHeight(browser, onResize);
  const { hasDomChanged, stop } = watchDomChanges(browser);
  return {
    hasDomChanged,
    stop: () => {
      stopWatchingHeight();
      stop();
    },
  };
}

function pageOf(entry: NavigationHistoryEntry | null): string {
  const { pathname, search } = new URL(entry?.url ?? 'about:blank');
  return pathname + search;
}

/**
 * Returns to a position, and again when a shorter screen moved the page after that. A move up right after a
 * change of the DOM is only a guess for a shorter screen. A person who drags the scrollbar while an
 * animation changes the DOM looks the same, so the page is free after `GUESSES_PER_VISIT` returns. Two are
 * enough for an app that shows two such screens while it opens.
 */
function restorePosition(browser: Window) {
  let restoring = new AbortController();
  let state: RestoreState = 'none';
  let wantedTop = 0;
  let guessesLeft = 0;
  let page: PageWatch | undefined;

  const mayBeMovedByBrowser = () =>
    guessesLeft > 0 && browser.scrollY < wantedTop && page?.hasDomChanged() === true;
  const stop = () => {
    restoring.abort();
    page?.stop();
    state = 'none';
  };
  const start = () => {
    restoring = new AbortController();
    state = 'moving';
    restore(browser, wantedTop, restoring.signal, () => {
      if (isAt(browser, wantedTop)) state = 'settled';
      else if (isTooShortFor(browser, wantedTop)) state = 'waiting';
      else stop();
    });
  };
  const onResize = () => {
    const isTooShort = isTooShortFor(browser, wantedTop);
    if (state === (isTooShort ? 'settled' : 'waiting')) start();
  };
  const moveTo = (top: number) => {
    wantedTop = top;
    guessesLeft = GUESSES_PER_VISIT;
    page = watchPage(browser, onResize);
    start();
  };
  const onScroll = () => {
    if (state !== 'settled' || isAt(browser, wantedTop)) return;
    if (isTooShortFor(browser, wantedTop)) {
      start();
    } else if (mayBeMovedByBrowser()) {
      guessesLeft -= 1;
      browser.scrollTo({ top: wantedTop, behavior: 'instant' });
    } else {
      stop();
    }
  };
  /** The wanted position while the page is not there yet, else `top`. */
  const positionToSave = (top: number): number => {
    const isLost =
      state === 'moving' ||
      state === 'waiting' ||
      (state === 'settled' && (isTooShortFor(browser, wantedTop) || mayBeMovedByBrowser()));
    return isLost ? wantedTop : top;
  };
  return { moveTo, stop, onScroll, positionToSave };
}

/**
 * Opens a new page at the top and returns to the old scroll position on Back and Forward. For apps
 * that write `history.pushState` themselves and scroll the window. Filters and other changes of the
 * same page belong into `history.replaceState`, which keeps the position. A restored position comes back
 * when a shorter screen moved it, until the user acts or the app scrolls. A scroll of the app up the page
 * within two frames of a change of the DOM looks like a shorter screen, so the position comes back after
 * it, at most twice for each visit. Call `stopScrollRestore` before such a scroll to keep it. Returns the
 * function that stops it. In a browser without the Navigation API it does nothing and the browser decides.
 */
export function startScrollHistory(browser: Window = window): () => void {
  const navigation = (browser as Partial<Pick<Window, 'navigation'>>).navigation;
  if (navigation === undefined) return () => undefined;
  const storage = sessionStorageOf(browser);
  const positions = readPositions(storage, navigation);
  const listening = new AbortController();
  const {
    moveTo,
    stop: stopRestoring,
    onScroll: checkMove,
    positionToSave,
  } = restorePosition(browser);
  let openKey = navigation.currentEntry?.key;
  let scrolledTop = browser.scrollY;

  const savePosition = (top: number) => {
    if (openKey !== undefined) positions.set(openKey, positionToSave(top));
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
  const onNavigate = ({ hashChange, navigationType }: NavigateEvent) => {
    if (hashChange && navigationType === 'replace') stopRestoring();
  };
  const onScroll = () => {
    scrolledTop = browser.scrollY;
    checkMove();
  };
  const onPageHide = () => {
    savePosition(scrolledTop);
    storage?.setItem(STORAGE_KEY, JSON.stringify(Object.fromEntries(positions)));
  };

  const { signal } = listening;
  navigation.addEventListener('currententrychange', onEntryChange, { signal });
  navigation.addEventListener('navigate', onNavigate, { signal });
  browser.addEventListener('scroll', onScroll, { signal, passive: true });
  browser.addEventListener('pagehide', onPageHide, { signal });
  browser.addEventListener(STOP_RESTORE_EVENT, stopRestoring, { signal });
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

/**
 * Gives up the position that `startScrollHistory` restores for the open page, so the next scroll of the app
 * stays. For a screen that always opens at the top, also after a reload: call it right before
 * `window.scrollTo(0, 0)`. Back returns to the position of the app after that. A call before
 * `startScrollHistory` has no effect.
 */
export function stopScrollRestore(browser: Window = window): void {
  browser.dispatchEvent(new Event(STOP_RESTORE_EVENT));
}
