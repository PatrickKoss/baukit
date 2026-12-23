import { hostElement, type HostRef } from './dom-boundary.js';

const UNAVAILABLE_SELECTOR = ':disabled, [inert], [inert] *';

export interface KeptFocus {
  /** Stops moving focus, and still holds back the overlays below. */
  pause(): void;
  /** Lets the overlay below take over. */
  release(): void;
}

interface FocusKeeper {
  readonly recover: () => void;
}

/** The open overlays of the page in the order they opened. Only the last one moves focus. */
const keepers: FocusKeeper[] = [];

function isLost(active: Element | null): boolean {
  return active === null || active === document.body || active.matches(UNAVAILABLE_SELECTOR);
}

function focusContainer(container: HTMLElement): void {
  container.focus({ preventScroll: true });
  if (document.activeElement === container || container.hasAttribute('tabindex')) return;
  container.setAttribute('tabindex', '-1');
  container.focus({ preventScroll: true });
}

/**
 * Brings focus back into the container when it falls to the document body, because its element was
 * disabled, removed or blurred. Browsers report these at different times, and some not at all, so
 * this reads the active element after each change of the page that can cause it.
 */
export function keepFocusInside(containerRef: HostRef): KeptFocus {
  let lastFocused: Element | null = null;
  let waitingFor: HTMLElement | null = null;
  let blurTimer: ReturnType<typeof setTimeout> | undefined;

  const recover = () => {
    const container = hostElement(containerRef);
    if (keepers.at(-1) !== keeper || !(container instanceof HTMLElement)) return;

    const active = document.activeElement;
    const lost = isLost(active);
    if (waitingFor?.isConnected === true && !waitingFor.matches(UNAVAILABLE_SELECTOR)) {
      if (lost || active === container) waitingFor.focus({ preventScroll: true });
      waitingFor = null;
      return;
    }
    if (!lost) return;

    waitingFor =
      lastFocused instanceof HTMLElement &&
      container.contains(lastFocused) &&
      lastFocused.matches(UNAVAILABLE_SELECTOR)
        ? lastFocused
        : null;
    focusContainer(container);
  };
  const keeper: FocusKeeper = { recover };

  const remember = () => {
    if (document.activeElement === hostElement(containerRef)) return;
    lastFocused = document.activeElement;
    waitingFor = null;
  };
  const onFocusOut = () => {
    clearTimeout(blurTimer);
    blurTimer = setTimeout(recover, 0);
  };
  const observer = new MutationObserver(recover);

  const pause = () => {
    clearTimeout(blurTimer);
    observer.disconnect();
    document.removeEventListener('focusin', remember);
    document.removeEventListener('focusout', onFocusOut);
  };

  keepers.push(keeper);
  remember();
  document.addEventListener('focusin', remember);
  document.addEventListener('focusout', onFocusOut);
  observer.observe(document.body, {
    attributeFilter: ['disabled', 'inert'],
    childList: true,
    subtree: true,
  });

  return {
    pause,
    release: () => {
      pause();
      const index = keepers.indexOf(keeper);
      if (index === -1) return;
      keepers.splice(index, 1);
      keepers.at(-1)?.recover();
    },
  };
}
