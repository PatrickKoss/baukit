// @vitest-environment jsdom
import { renderHook } from '@testing-library/react';
import { useEffect, type RefObject } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';

const platform = { OS: 'ios' };
const focusAccessibilityElement = vi.hoisted(() => vi.fn<(ref: unknown) => boolean>());

vi.mock('react-native', () => ({
  get Platform() {
    return platform;
  },
}));
vi.mock('./native-focus.js', () => ({ focusAccessibilityElement }));

import type { RouteFocusController, RouteFocusTarget } from './route-focus.js';
import { createRouteHeadingFocusEffect, useRouteHeadingFocus } from './route-heading-focus.js';

describe('route heading focus', () => {
  afterEach(() => {
    vi.restoreAllMocks();
    focusAccessibilityElement.mockReset();
  });

  it('passes the mounted heading to the web controller and returns its cleanup', () => {
    const heading = { focus: vi.fn() } as unknown as RouteFocusTarget;
    const headingRef: RefObject<object | null> = { current: heading };
    const cleanup = vi.fn();
    let target: (() => RouteFocusTarget | null) | undefined;
    const controller = {
      enterRoute: vi.fn((nextTarget: () => RouteFocusTarget | null) => {
        target = nextTarget;
        return cleanup;
      }),
      dispose: vi.fn(),
    } satisfies RouteFocusController;

    const effectCleanup = createRouteHeadingFocusEffect(controller, headingRef, true);

    expect(controller.enterRoute).toHaveBeenCalledTimes(1);
    expect(target?.()).toBe(heading);
    expect(effectCleanup).toBe(cleanup);
  });

  it('does nothing before the heading is ready', () => {
    const controller = { enterRoute: vi.fn(), dispose: vi.fn() } satisfies RouteFocusController;
    const requestFrame = vi.spyOn(globalThis, 'requestAnimationFrame');
    const headingRef: RefObject<object | null> = { current: null };

    expect(createRouteHeadingFocusEffect(controller, headingRef, false)).toBeUndefined();
    expect(createRouteHeadingFocusEffect(null, headingRef, false)).toBeUndefined();
    expect(controller.enterRoute).not.toHaveBeenCalled();
    expect(requestFrame).not.toHaveBeenCalled();
  });

  it('moves native screen-reader focus to the heading on the next frame', () => {
    let frameCallback: FrameRequestCallback | undefined;
    vi.spyOn(globalThis, 'requestAnimationFrame').mockImplementation((callback) => {
      frameCallback = callback;
      return 7;
    });
    const headingRef: RefObject<object | null> = { current: {} };

    createRouteHeadingFocusEffect(null, headingRef, true);
    expect(focusAccessibilityElement).not.toHaveBeenCalled();

    frameCallback?.(0);
    expect(focusAccessibilityElement).toHaveBeenCalledWith(headingRef);
  });

  it('cancels the pending native focus when the route loses focus', () => {
    vi.spyOn(globalThis, 'requestAnimationFrame').mockReturnValue(7);
    const cancelFrame = vi.spyOn(globalThis, 'cancelAnimationFrame').mockReturnValue(undefined);

    const cleanup = createRouteHeadingFocusEffect(null, { current: {} }, true);
    cleanup?.();

    expect(cancelFrame).toHaveBeenCalledWith(7);
  });

  it('focuses the native heading while the route is focused', () => {
    let frameCallback: FrameRequestCallback | undefined;
    vi.spyOn(globalThis, 'requestAnimationFrame').mockImplementation((callback) => {
      frameCallback = callback;
      return 9;
    });
    const cancelFrame = vi.spyOn(globalThis, 'cancelAnimationFrame').mockReturnValue(undefined);
    const headingRef: RefObject<object | null> = { current: {} };

    const { rerender, unmount } = renderHook(
      ({ ready }: { ready: boolean }) => {
        const effect = useRouteHeadingFocus(headingRef, ready);
        useEffect(effect, [effect]);
      },
      { initialProps: { ready: false } },
    );
    expect(frameCallback).toBeUndefined();

    rerender({ ready: true });
    frameCallback?.(0);
    expect(focusAccessibilityElement).toHaveBeenCalledWith(headingRef);

    unmount();
    expect(cancelFrame).toHaveBeenCalledWith(9);
  });
});
