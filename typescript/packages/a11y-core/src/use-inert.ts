import { useEffect } from 'react';

import {
  asTreeElement,
  type AttributeHost,
  type HostRef,
  type QueryRoot,
  type TreeElement,
} from './dom-boundary.js';
import { hasDocument } from './platform.js';

const MANAGED_ARIA_HIDDEN_INERT = 'data-baukit-aria-hidden-inert';

/** Put this attribute on an element that must stay focusable while aria-hidden. */
export const ARIA_HIDDEN_INERT_OPT_OUT = 'data-baukit-inert-opt-out';

/**
 * Routers mark inactive web scenes aria-hidden, but aria-hidden alone leaves
 * their descendants in the keyboard focus order. This keeps inert in lockstep
 * without relying on React Native Web to forward an unknown DOM prop.
 */
export function syncAriaHiddenInert(root: QueryRoot): void {
  for (const element of root.querySelectorAll(
    `[aria-hidden="true"], [${MANAGED_ARIA_HIDDEN_INERT}]`,
  )) {
    const shouldBeInert =
      element.getAttribute('aria-hidden') === 'true' &&
      !element.hasAttribute(ARIA_HIDDEN_INERT_OPT_OUT);

    if (shouldBeInert) {
      if (!element.hasAttribute('inert')) {
        element.setAttribute('inert', '');
        element.setAttribute(MANAGED_ARIA_HIDDEN_INERT, '');
      }
    } else if (element.hasAttribute(MANAGED_ARIA_HIDDEN_INERT)) {
      element.removeAttribute(MANAGED_ARIA_HIDDEN_INERT);
      element.removeAttribute('inert');
    }
  }
}

/** Mirrors aria-hidden onto inert for the whole document while mounted. */
export function useAriaHiddenInert(): void {
  useEffect(() => {
    if (!hasDocument()) return;

    const body = document.body;
    const root: QueryRoot = {
      querySelectorAll: (selector) => Array.from(body.querySelectorAll(selector)),
    };
    syncAriaHiddenInert(root);
    const observer = new MutationObserver(() => {
      syncAriaHiddenInert(root);
    });
    observer.observe(document.body, {
      attributeFilter: ['aria-hidden'],
      attributes: true,
      childList: true,
      subtree: true,
    });

    return () => {
      observer.disconnect();
      const managed: Iterable<AttributeHost> = root.querySelectorAll(
        `[${MANAGED_ARIA_HIDDEN_INERT}]`,
      );
      for (const element of managed) {
        element.removeAttribute(MANAGED_ARIA_HIDDEN_INERT);
        element.removeAttribute('inert');
      }
    };
  }, []);
}

interface OverlayClaim {
  readonly inert: boolean;
}

interface OverlayClaims {
  readonly claims: OverlayClaim[];
  readonly wasInert: boolean;
}

const overlayClaims = new WeakMap<object, OverlayClaims>();

/** The overlay that opened last decides. Without one, the element is as it was before. */
function applyClaims(element: TreeElement, { claims, wasInert }: OverlayClaims): void {
  if (wasInert || claims.at(-1)?.inert === true) element.setAttribute('inert', '');
  else element.removeAttribute('inert');
}

function claim(element: TreeElement, inert: boolean): () => void {
  const state = overlayClaims.get(element) ?? {
    claims: [],
    wasInert: element.hasAttribute('inert'),
  };
  const own: OverlayClaim = { inert };
  overlayClaims.set(element, state);
  state.claims.push(own);
  applyClaims(element, state);

  return () => {
    const index = state.claims.indexOf(own);
    if (index === -1) return;
    state.claims.splice(index, 1);
    applyClaims(element, state);
    if (state.claims.length === 0) overlayClaims.delete(element);
  };
}

/**
 * Marks every ancestor sibling of the container inert, preserving its own subtree. The container
 * and its ancestors stay usable even if an overlay that opened earlier had marked them.
 */
export function makeOutsideSiblingsInert(container: TreeElement): () => void {
  const releases: (() => void)[] = [];
  const body: unknown = typeof document === 'undefined' ? undefined : document.body;
  let branch: TreeElement = container;

  while (branch.parentElement !== null) {
    const parent: TreeElement = branch.parentElement;
    for (const child of Array.from(parent.children)) {
      releases.push(claim(child, child !== branch));
    }
    branch = parent;
    if (body !== undefined && (parent as unknown) === body) break;
  }

  return () => {
    for (const release of releases.reverse()) release();
  };
}

/** Makes content outside a web overlay unavailable while the overlay is active. */
export function useInert(containerRef: HostRef, active: boolean): void {
  useEffect(() => {
    if (!hasDocument() || !active) return;
    const container = asTreeElement(containerRef);
    if (!container?.parentElement) return;
    return makeOutsideSiblingsInert(container);
  }, [active, containerRef]);
}
