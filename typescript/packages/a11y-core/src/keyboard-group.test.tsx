// @vitest-environment jsdom
import { act, cleanup, render, screen } from '@testing-library/react';
import { useImperativeHandle, useRef, type CSSProperties, type ReactNode, type Ref } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

type Measured = (x: number, y: number, width: number, height: number) => void;
type Style = CSSProperties | false | undefined | readonly Style[];

interface HostProps {
  readonly children?: ReactNode;
  readonly onFocus?: () => void;
  readonly onLayout?: (event: object) => void;
  readonly ref?: Ref<unknown>;
  readonly style?: Style;
  readonly testID?: string;
}

interface ScrollProps extends HostProps {
  readonly automaticallyAdjustKeyboardInsets?: boolean;
  readonly keyboardShouldPersistTaps?: string;
  readonly onContentSizeChange?: (width: number, height: number) => void;
  readonly onScrollBeginDrag?: (event: object) => void;
  readonly scrollsChildToFocus?: boolean;
}

interface Span {
  readonly top: number;
  readonly height: number;
}

const PAGE_WIDTH = 411;
const PAGE_HEIGHT = 900;
const KEYBOARD_TOP = 600;

const device = vi.hoisted(() => ({
  os: 'android',
  keyboardTop: undefined as number | undefined,
  listeners: new Map<string, Set<() => void>>(),
  frames: new Map<number, () => void>(),
  lastFrame: 0,
  scrollViews: new Map<string, object>(),
  content: new Map<string, { top: number; height: number }>(),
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
  TextInput: {
    State: {
      currentlyFocusedInput: () =>
        document.activeElement instanceof HTMLInputElement ? document.activeElement : null,
    },
  },
  Keyboard: {
    isVisible: () => device.keyboardTop !== undefined,
    metrics: () => (device.keyboardTop === undefined ? undefined : { screenY: device.keyboardTop }),
    addListener: (name: string, listener: () => void) => {
      const listeners = device.listeners.get(name) ?? new Set();
      device.listeners.set(name, listeners.add(listener));
      return { remove: () => listeners.delete(listener) };
    },
  },
  View: ({ children, onFocus, ref, style, testID }: HostProps) => {
    const element = useRef<HTMLDivElement>(null);
    useImperativeHandle(ref, () => {
      if (!element.current) throw new Error('the view is not mounted');
      return Object.assign(element.current, {
        measureInWindow: (measured: Measured) => {
          measured(0, 0, PAGE_WIDTH, PAGE_HEIGHT);
        },
      });
    });
    return (
      <div data-testid={testID} onFocus={onFocus} ref={element} style={flatten(style)}>
        {children}
      </div>
    );
  },
  ScrollView: (props: ScrollProps) => {
    device.scrollViews.set(props.testID ?? '', props);
    const attach = (element: HTMLDivElement | null): void => {
      if (!element) return;
      Object.assign(element, {
        scrollTo: ({ y }: { y: number }) => {
          element.scrollTop = y;
        },
      });
    };
    return (
      <div data-scroll="" data-testid={props.testID} ref={attach}>
        {props.children}
      </div>
    );
  },
}));

import {
  KeyboardAwareScrollView,
  keyboardAwareScrollProps,
  KeyboardAwareView,
  KeyboardGroup,
} from './native.js';
import { ScrollView } from 'react-native';

function settle(): void {
  while (device.frames.size > 0) {
    const due = [...device.frames.values()];
    device.frames.clear();
    act(() => {
      for (const run of due) run();
    });
  }
}

function setKeyboard(top: number | undefined): void {
  device.keyboardTop = top;
  act(() => {
    const name = top === undefined ? 'keyboardDidHide' : 'keyboardDidShow';
    for (const listener of device.listeners.get(name) ?? []) listener();
  });
  settle();
}

function scrollProps(): ScrollProps {
  const props = device.scrollViews.get('scroll');
  if (!props) throw new Error('the scroll view is not mounted');
  return props;
}

function place(spans: Readonly<Record<string, Span>>): void {
  for (const [name, span] of Object.entries(spans)) device.content.set(name, span);
}

function changeContent(spans: Readonly<Record<string, Span>>): void {
  place(spans);
  act(() => {
    scrollProps().onContentSizeChange?.(PAGE_WIDTH, 2000);
  });
  settle();
}

function focus(name: string): void {
  act(() => {
    screen.getByTestId(name).focus();
  });
  settle();
}

function dragTo(offset: number): void {
  act(() => {
    scrollProps().onScrollBeginDrag?.({});
  });
  screen.getByTestId('scroll').scrollTop = offset;
}

function scrollOffset(): number {
  return screen.getByTestId('scroll').scrollTop;
}

/** The offset at which `bottom` of the content touches the keyboard. */
function offsetAbove(bottom: number): number {
  return bottom - KEYBOARD_TOP;
}

function rectOf(element: HTMLElement): DOMRect {
  if ('scroll' in element.dataset) {
    const page = element.closest<HTMLElement>('[style]');
    const padding = Number.parseFloat(page?.style.paddingBottom ?? '') || 0;
    return new DOMRect(0, 0, PAGE_WIDTH, PAGE_HEIGHT - padding);
  }
  const span = device.content.get(element.dataset['testid'] ?? '');
  if (!span) throw new Error('an unplaced view was measured');
  let scrolled = 0;
  for (let parent = element.parentElement; parent; parent = parent.parentElement) {
    scrolled += parent.scrollTop;
  }
  return new DOMRect(0, span.top - scrolled, PAGE_WIDTH, span.height);
}

beforeEach(() => {
  device.os = 'android';
  device.keyboardTop = undefined;
  device.frames.clear();
  device.scrollViews.clear();
  device.content.clear();
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (
    this: HTMLElement,
  ) {
    return rectOf(this);
  });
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
  vi.restoreAllMocks();
});

const FIELD = { top: 700, height: 50 };
const GROUP = { top: 680, height: 140 };
const GROUP_BOTTOM = GROUP.top + GROUP.height;
const GROWN = { field: { top: 700, height: 250 }, group: { top: 680, height: 340 } };
const GROWN_BOTTOM = GROWN.group.top + GROWN.group.height;

function renderForm(): void {
  place({ field: FIELD, group: GROUP, second: { top: 1000, height: 50 } });
  render(
    <KeyboardAwareView testID="page">
      <KeyboardAwareScrollView testID="scroll">
        <KeyboardGroup testID="group">
          <input data-testid="field" />
          <button type="button">Send</button>
        </KeyboardGroup>
        <input data-testid="second" />
      </KeyboardAwareScrollView>
    </KeyboardAwareView>,
  );
}

function openForm(): void {
  renderForm();
  focus('field');
  setKeyboard(KEYBOARD_TOP);
}

describe.each(['android', 'ios'])('a field in a group on %s', (os) => {
  beforeEach(() => {
    device.os = os;
  });

  it('is above the keyboard together with the button below it', () => {
    openForm();

    expect(scrollOffset()).toBe(offsetAbove(GROUP_BOTTOM));
  });

  it('moves with the whole group when it gets the focus while the keyboard is open', () => {
    openForm();
    focus('second');
    expect(scrollOffset()).toBe(offsetAbove(1050));
    screen.getByTestId('scroll').scrollTop = 0;

    focus('field');

    expect(scrollOffset()).toBe(offsetAbove(GROUP_BOTTOM));
  });

  it('wins when the group is taller than the space above the keyboard', () => {
    openForm();

    changeContent({ group: { top: 100, height: 720 } });
    screen.getByTestId('scroll').scrollTop = 0;
    changeContent({});

    expect(scrollOffset()).toBe(offsetAbove(FIELD.top + FIELD.height));
  });

  it('uses the largest group that fits when groups lie in each other', () => {
    place({ field: FIELD, inner: GROUP, middle: { top: 650, height: 300 } });
    place({ outer: { top: 0, height: 1900 } });
    render(
      <KeyboardAwareView testID="page">
        <KeyboardAwareScrollView testID="scroll">
          <KeyboardGroup testID="outer">
            <KeyboardGroup testID="middle">
              <KeyboardGroup testID="inner">
                <input data-testid="field" />
              </KeyboardGroup>
            </KeyboardGroup>
          </KeyboardGroup>
        </KeyboardAwareScrollView>
      </KeyboardAwareView>,
    );
    focus('field');
    setKeyboard(KEYBOARD_TOP);

    expect(scrollOffset()).toBe(offsetAbove(950));
  });

  it('stays above the keyboard while the field grows', () => {
    openForm();

    changeContent(GROWN);

    expect(scrollOffset()).toBe(offsetAbove(GROWN_BOTTOM));
  });

  it('stays above the keyboard when the content above it grows', () => {
    openForm();

    changeContent({ field: { top: 800, height: 50 }, group: { top: 780, height: 140 } });

    expect(scrollOffset()).toBe(offsetAbove(GROUP_BOTTOM + 100));
  });

  it('scrolls back into view from above the visible part', () => {
    openForm();
    screen.getByTestId('scroll').scrollTop = 900;

    changeContent({});

    expect(scrollOffset()).toBe(GROUP.top);
  });

  it('leaves a field that grew taller than the visible part to the system', () => {
    openForm();
    const before = scrollOffset();

    changeContent({ field: { top: 700, height: 700 }, group: { top: 680, height: 800 } });

    expect(scrollOffset()).toBe(before);
  });

  it('works in a plain ScrollView that has only the scroll props', () => {
    place({ field: FIELD, group: GROUP });
    render(
      <KeyboardAwareView testID="page">
        <ScrollView {...keyboardAwareScrollProps} testID="scroll">
          <KeyboardGroup testID="group">
            <input data-testid="field" />
          </KeyboardGroup>
        </ScrollView>
      </KeyboardAwareView>,
    );
    focus('field');

    setKeyboard(KEYBOARD_TOP);

    expect(scrollOffset()).toBe(offsetAbove(GROUP_BOTTOM));
  });
});

describe.each(['android', 'ios'])('a page scrolled by hand on %s', (os) => {
  const BY_HAND = 40;

  beforeEach(() => {
    device.os = os;
    openForm();
    dragTo(BY_HAND);
  });

  it('stays when the content changes and the field keeps its height', () => {
    changeContent({ group: { top: 680, height: 160 } });

    expect(scrollOffset()).toBe(BY_HAND);
  });

  it('stays when the open keyboard only changes its height', () => {
    setKeyboard(KEYBOARD_TOP - 40);

    expect(scrollOffset()).toBe(BY_HAND);
  });

  it('follows again once the field has a new height', () => {
    changeContent(GROWN);
    expect(scrollOffset()).toBe(offsetAbove(GROWN_BOTTOM));

    screen.getByTestId('scroll').scrollTop = 0;
    changeContent({});

    expect(scrollOffset()).toBe(offsetAbove(GROWN_BOTTOM));
  });

  it('follows again once a field gets the focus', () => {
    focus('second');

    expect(scrollOffset()).toBe(offsetAbove(1050));
  });

  it('follows again once the keyboard was closed and opens', () => {
    setKeyboard(undefined);

    setKeyboard(KEYBOARD_TOP);

    expect(scrollOffset()).toBe(offsetAbove(GROUP_BOTTOM));
  });
});

it('keeps Android from scrolling to the cursor only while the page is held', () => {
  openForm();
  expect(scrollProps().scrollsChildToFocus).toBeUndefined();

  dragTo(40);
  expect(scrollProps().scrollsChildToFocus).toBe(false);

  changeContent(GROWN);
  expect(scrollProps().scrollsChildToFocus).toBeUndefined();
});

it('does not hold a page that was scrolled while the keyboard was closed', () => {
  renderForm();
  dragTo(40);
  expect(scrollProps().scrollsChildToFocus).toBeUndefined();

  focus('field');
  setKeyboard(KEYBOARD_TOP);

  expect(scrollOffset()).toBe(offsetAbove(GROUP_BOTTOM));
});

it.each(['android', 'ios'])('a dialog on %s leaves the page behind it alone', (os) => {
  device.os = os;
  place({ field: FIELD, group: GROUP });
  render(
    <KeyboardAwareView testID="page">
      <KeyboardAwareScrollView testID="scroll">
        <KeyboardAwareView testID="dialog">
          <KeyboardAwareScrollView testID="dialog-scroll">
            <KeyboardGroup testID="group">
              <input data-testid="field" />
            </KeyboardGroup>
          </KeyboardAwareScrollView>
        </KeyboardAwareView>
      </KeyboardAwareScrollView>
    </KeyboardAwareView>,
  );
  const dialogStillMoves = vi.fn();
  Object.assign(screen.getByTestId('dialog-scroll'), { scrollTo: dialogStillMoves });
  focus('field');

  setKeyboard(KEYBOARD_TOP);
  changeContent({});

  expect(dialogStillMoves).toHaveBeenCalledWith({ y: offsetAbove(GROUP_BOTTOM) });
  expect(scrollOffset()).toBe(0);
});

it('a page without a group or KeyboardAwareScrollView on iOS is left to the system', () => {
  device.os = 'ios';
  place({ field: FIELD });
  render(
    <KeyboardAwareView testID="page">
      <ScrollView {...keyboardAwareScrollProps} testID="scroll">
        <input data-testid="field" />
      </ScrollView>
    </KeyboardAwareView>,
  );

  focus('field');
  setKeyboard(KEYBOARD_TOP);

  expect(scrollOffset()).toBe(0);
});

it('on web nothing scrolls, because the browser reports no keyboard', () => {
  device.os = 'web';
  renderForm();

  focus('field');
  changeContent(GROWN);

  expect(scrollOffset()).toBe(0);
  expect(screen.getByTestId('page').style.paddingBottom).toBe('');
});

it('passes the handlers of the app on and sets the scroll props', () => {
  const onContentSizeChange = vi.fn();
  const onLayout = vi.fn();
  const onScrollBeginDrag = vi.fn();
  const onFocus = vi.fn();
  render(
    <KeyboardAwareView onFocus={onFocus}>
      <KeyboardAwareScrollView
        onContentSizeChange={onContentSizeChange}
        onLayout={onLayout}
        onScrollBeginDrag={onScrollBeginDrag}
        testID="scroll"
      >
        <input data-testid="field" />
      </KeyboardAwareScrollView>
    </KeyboardAwareView>,
  );

  focus('field');
  act(() => {
    scrollProps().onContentSizeChange?.(PAGE_WIDTH, 500);
    scrollProps().onLayout?.({ name: 'layout' });
    scrollProps().onScrollBeginDrag?.({ name: 'drag' });
  });

  expect(onFocus).toHaveBeenCalledOnce();
  expect(onContentSizeChange).toHaveBeenCalledExactlyOnceWith(PAGE_WIDTH, 500);
  expect(onLayout).toHaveBeenCalledExactlyOnceWith({ name: 'layout' });
  expect(onScrollBeginDrag).toHaveBeenCalledExactlyOnceWith({ name: 'drag' });
  expect(scrollProps()).toMatchObject(keyboardAwareScrollProps);
});

it('stops waiting on unmount', () => {
  openForm();
  act(() => {
    scrollProps().onContentSizeChange?.(PAGE_WIDTH, 500);
  });
  expect(device.frames.size).toBe(1);

  cleanup();

  expect(device.frames.size).toBe(0);
});
