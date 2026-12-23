// @vitest-environment jsdom
import { act, cleanup, render, renderHook, screen } from '@testing-library/react';
import { useImperativeHandle, type CSSProperties, type ReactNode, type Ref } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

type Measured = (x: number, y: number, width: number, height: number) => void;
type Style = CSSProperties | false | undefined | readonly Style[];

interface ViewProps {
  readonly children?: ReactNode;
  readonly onLayout?: (event: object) => void;
  readonly ref?: Ref<{ measureInWindow: (measured: Measured) => void }>;
  readonly style?: Style;
  readonly testID?: string;
}

const PAGE_WIDTH = 411;
const TAB_BAR_TOP = 792;
const WINDOW_BOTTOM = 914;
const KEYBOARD_TOP = 622;

const device = vi.hoisted(() => ({
  os: 'android',
  frame: { y: 0, height: 0 },
  keyboardTop: undefined as number | undefined,
  listeners: new Map<string, Set<() => void>>(),
  layout: undefined as (() => void) | undefined,
  frames: new Map<number, () => void>(),
  lastFrame: 0,
}));

function flatten(style: Style): CSSProperties {
  if (style === undefined || style === false) return {};
  if (!('map' in style)) return style;
  return style.reduce<CSSProperties>((merged, entry) => ({ ...merged, ...flatten(entry) }), {});
}

vi.mock('react-native', () => ({
  Platform: {
    get OS() {
      return device.os;
    },
  },
  StyleSheet: { create: (styles: object) => styles },
  Keyboard: {
    isVisible: () => device.keyboardTop !== undefined,
    metrics: () => (device.keyboardTop === undefined ? undefined : { screenY: device.keyboardTop }),
    addListener: (name: string, listener: () => void) => {
      const listeners = device.listeners.get(name) ?? new Set();
      device.listeners.set(name, listeners.add(listener));
      return { remove: () => listeners.delete(listener) };
    },
  },
  View: ({ children, onLayout, ref, style, testID }: ViewProps) => {
    useImperativeHandle(ref, () => ({
      measureInWindow: (measured) => {
        measured(0, device.frame.y, PAGE_WIDTH, device.frame.height);
      },
    }));
    device.layout = () => onLayout?.({});
    return (
      <div data-testid={testID} style={flatten(style)}>
        {children}
      </div>
    );
  },
}));

import { keyboardAwareScrollProps, KeyboardAwareView, useKeyboardOpen } from './native.js';

function emit(name: string): void {
  act(() => {
    for (const listener of device.listeners.get(name) ?? []) listener();
  });
}

function runFrame(): void {
  const due = [...device.frames.values()];
  device.frames.clear();
  act(() => {
    for (const run of due) run();
  });
}

function settle(): void {
  while (device.frames.size > 0) runFrame();
}

function reportKeyboard(top: number): void {
  device.keyboardTop = top;
  emit('keyboardDidShow');
}

function openKeyboard(top: number): void {
  reportKeyboard(top);
  settle();
}

function closeKeyboard(): void {
  device.keyboardTop = undefined;
  emit('keyboardDidHide');
}

function layOut(y: number, bottom: number): void {
  device.frame = { y, height: bottom - y };
  act(() => {
    device.layout?.();
  });
  settle();
}

function bottomPadding(): string {
  return screen.getByTestId('page').style.paddingBottom;
}

function openListeners(): number {
  return [...device.listeners.values()].reduce((total, listeners) => total + listeners.size, 0);
}

beforeEach(() => {
  device.os = 'android';
  device.keyboardTop = undefined;
  device.frame = { y: 0, height: TAB_BAR_TOP };
  device.frames.clear();
  vi.stubGlobal('requestAnimationFrame', (run: () => void) => {
    device.lastFrame += 1;
    device.frames.set(device.lastFrame, run);
    return device.lastFrame;
  });
  vi.stubGlobal('cancelAnimationFrame', (frame: number) => device.frames.delete(frame));
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('KeyboardAwareView on Android', () => {
  it('pads only the part the keyboard covers, so a tab bar below is not counted', () => {
    render(<KeyboardAwareView testID="page" />);
    expect(bottomPadding()).toBe('');

    openKeyboard(KEYBOARD_TOP);

    expect(bottomPadding()).toBe(`${String(TAB_BAR_TOP - KEYBOARD_TOP)}px`);
  });

  it('counts the space above the view, such as a header', () => {
    device.frame = { y: 80, height: WINDOW_BOTTOM - 80 };
    render(<KeyboardAwareView testID="page" />);

    openKeyboard(KEYBOARD_TOP);

    expect(bottomPadding()).toBe(`${String(WINDOW_BOTTOM - KEYBOARD_TOP)}px`);
  });

  it('adds nothing when the window already shrank above the keyboard', () => {
    render(<KeyboardAwareView testID="page" />);
    layOut(0, KEYBOARD_TOP);

    openKeyboard(KEYBOARD_TOP);

    expect(bottomPadding()).toBe('');
  });

  it('follows a keyboard that changes its height and returns to the old layout', () => {
    render(<KeyboardAwareView testID="page" style={{ paddingBottom: 24 }} />);
    openKeyboard(KEYBOARD_TOP);
    openKeyboard(KEYBOARD_TOP - 50);
    expect(bottomPadding()).toBe(`${String(TAB_BAR_TOP - KEYBOARD_TOP + 50)}px`);

    closeKeyboard();

    expect(bottomPadding()).toBe('24px');
  });

  it('measures again when a rotation lays the page out while the keyboard is open', () => {
    const onLayout = vi.fn();
    render(<KeyboardAwareView testID="page" onLayout={onLayout} />);
    openKeyboard(KEYBOARD_TOP);

    device.keyboardTop = 180;
    layOut(0, 330);

    expect(bottomPadding()).toBe('150px');
    expect(onLayout).toHaveBeenCalledOnce();
  });

  it('covers a view that mounts while the keyboard is open', () => {
    device.keyboardTop = KEYBOARD_TOP;
    render(<KeyboardAwareView testID="page" />);

    layOut(0, WINDOW_BOTTOM);

    expect(bottomPadding()).toBe(`${String(WINDOW_BOTTOM - KEYBOARD_TOP)}px`);
  });

  it('shrinks only in a frame after content that changed with the keyboard was mounted', () => {
    function PageWithInset() {
      return (
        <KeyboardAwareView testID="page">{useKeyboardOpen() ? 'open' : 'closed'}</KeyboardAwareView>
      );
    }
    render(<PageWithInset />);

    reportKeyboard(KEYBOARD_TOP);
    runFrame();

    expect(screen.getByTestId('page').textContent).toBe('open');
    expect(bottomPadding()).toBe('');

    runFrame();

    expect(bottomPadding()).toBe(`${String(TAB_BAR_TOP - KEYBOARD_TOP)}px`);
  });

  it.each([0, 1])('stays as it is when the keyboard closes again after %i frames', (frames) => {
    render(<KeyboardAwareView testID="page" />);
    reportKeyboard(KEYBOARD_TOP);
    for (let frame = 0; frame < frames; frame += 1) runFrame();

    closeKeyboard();

    expect(device.frames.size).toBe(0);
    expect(bottomPadding()).toBe('');
  });

  it('stops listening and measuring on unmount', () => {
    const view = render(<KeyboardAwareView testID="page" />);
    expect(openListeners()).toBeGreaterThan(0);
    reportKeyboard(KEYBOARD_TOP);

    view.unmount();

    expect(openListeners()).toBe(0);
    expect(device.frames.size).toBe(0);
  });
});

describe.each(['ios', 'web'])('KeyboardAwareView on %s', (os) => {
  it('never pads, because the scroll view or the browser makes the room', () => {
    device.os = os;
    render(<KeyboardAwareView testID="page" />);

    openKeyboard(KEYBOARD_TOP);
    layOut(0, WINDOW_BOTTOM);

    expect(bottomPadding()).toBe('');
  });
});

describe('keyboardAwareScrollProps', () => {
  it('turns on the iOS inset and lets the first tap reach a button', () => {
    expect(keyboardAwareScrollProps).toEqual({
      automaticallyAdjustKeyboardInsets: true,
      keyboardShouldPersistTaps: 'handled',
    });
  });
});

describe('useKeyboardOpen', () => {
  it('follows the keyboard and stops listening on unmount', () => {
    const view = renderHook(() => useKeyboardOpen());
    expect(view.result.current).toBe(false);

    openKeyboard(KEYBOARD_TOP);
    expect(view.result.current).toBe(true);

    closeKeyboard();
    expect(view.result.current).toBe(false);

    view.unmount();
    expect(openListeners()).toBe(0);
  });

  it('is true on the first render when the keyboard was already open', () => {
    device.keyboardTop = KEYBOARD_TOP;

    expect(renderHook(() => useKeyboardOpen()).result.current).toBe(true);
  });
});
