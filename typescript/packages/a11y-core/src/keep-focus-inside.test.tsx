// @vitest-environment jsdom
import { act, cleanup, render as mount } from '@testing-library/react';
import { createRef, useEffect, useRef, useState, type ReactNode, type RefObject } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { useFocusTrap } from './use-focus-trap.js';
import { useRovingMenu } from './use-roving-menu.js';

let update: (children: ReactNode) => void;

beforeEach(() => {
  update = mount(null).rerender;
});

afterEach(() => {
  cleanup();
  refs.clear();
  vi.unstubAllGlobals();
});

/** Ends after the observers, which hear of a change in a microtask, and the timers set so far. */
function nextTask(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

async function render(children: ReactNode): Promise<void> {
  update(children);
  await act(nextTask);
}

interface DialogProps {
  readonly children?: ReactNode;
  readonly name: string;
  readonly onEscape?: () => void;
  readonly open?: boolean;
  readonly tabIndex?: number;
}

const refs = new Map<string, RefObject<HTMLElement | null>>();

function refFor(name: string): RefObject<HTMLElement | null> {
  const ref = refs.get(name) ?? createRef<HTMLElement>();
  refs.set(name, ref);
  return ref;
}

function Dialog({ children, name, onEscape, open = true, tabIndex }: DialogProps): ReactNode {
  const containerRef = refFor(name);
  const { onKeyDown } = useFocusTrap({ active: open, containerRef, onEscape });
  if (!open) return null;
  return (
    <section ref={containerRef} id={name} tabIndex={tabIndex} onKeyDown={onKeyDown}>
      <input id={`${name}-first`} />
      {children}
    </section>
  );
}

function element(id: string): HTMLElement {
  const found = document.getElementById(id);
  if (found === null) throw new Error(`no element ${id}`);
  return found;
}

async function focus(id: string): Promise<void> {
  act(() => {
    element(id).focus();
  });
  await act(nextTask);
}

function press(key: string): void {
  act(() => {
    document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, key }));
  });
}

const focused = () => document.activeElement?.id ?? '';

describe('focus that falls to the body while a trap is active', () => {
  it('waits on the container while its button is disabled, then returns to the button', async () => {
    const onEscape = vi.fn();
    const dialog = (disabled: boolean) => (
      <Dialog name="dialog" onEscape={onEscape} tabIndex={-1}>
        <button id="save" disabled={disabled} />
      </Dialog>
    );
    await render(dialog(false));
    await focus('save');

    await render(dialog(true));
    expect(focused()).toBe('dialog');
    press('Escape');
    expect(onEscape).toHaveBeenCalledOnce();

    await render(dialog(false));
    expect(focused()).toBe('save');
  });

  it.each(['disabled', 'inert'])('returns when a fieldset is no longer %s', async (state) => {
    const dialog = (busy: boolean) => (
      <Dialog name="dialog" tabIndex={-1}>
        <fieldset {...{ [state]: busy }}>
          <button id="save" />
        </fieldset>
      </Dialog>
    );
    await render(dialog(false));
    await focus('save');
    await render(dialog(true));
    expect(focused()).toBe('dialog');
    await render(dialog(false));
    expect(focused()).toBe('save');
  });

  it('leaves focus where a person moved it while the button was disabled', async () => {
    const dialog = (disabled: boolean) => (
      <Dialog name="dialog" tabIndex={-1}>
        <button id="save" disabled={disabled} />
      </Dialog>
    );
    await render(dialog(false));
    await focus('save');
    await render(dialog(true));
    await focus('dialog-first');
    await render(dialog(false));
    expect(focused()).toBe('dialog-first');
  });

  it.each([
    ['replaced', <button key="new" id="save" />],
    ['removed', null],
  ])('moves to the container when the button is %s', async (_change, after) => {
    await render(
      <Dialog name="dialog" tabIndex={-1}>
        <button key="old" id="save" />
      </Dialog>,
    );
    await focus('save');
    await render(
      <Dialog name="dialog" tabIndex={-1}>
        {after}
      </Dialog>,
    );
    expect(focused()).toBe('dialog');
  });

  it('moves to the container after a blur', async () => {
    await render(<Dialog name="dialog" tabIndex={-1} />);
    element('dialog-first').blur();
    await act(nextTask);
    expect(focused()).toBe('dialog');
  });

  it('makes a container without a tabindex focusable', async () => {
    await render(
      <Dialog name="dialog">
        <button id="save" />
      </Dialog>,
    );
    await focus('save');
    expect(element('dialog').hasAttribute('tabindex')).toBe(false);
    await render(<Dialog name="dialog" />);
    expect(focused()).toBe('dialog');
    expect(element('dialog').getAttribute('tabindex')).toBe('-1');
  });

  it('does not pull back focus from an element outside', async () => {
    await render(
      <>
        <button id="outside" />
        <Dialog name="dialog" tabIndex={-1} />
      </>,
    );
    await focus('outside');
    expect(focused()).toBe('outside');
  });

  it('leaves the body focused once the trap is closed', async () => {
    await render(<Dialog name="dialog" tabIndex={-1} />);
    await render(<Dialog name="dialog" open={false} />);
    await render(<p>changed</p>);
    expect(document.activeElement).toBe(document.body);
  });
});

describe('nested traps', () => {
  const nested = (innerOpen: boolean, saveDisabled = false, opener = true) => (
    <>
      <Dialog name="outer" tabIndex={-1}>
        {opener ? <button id="opener" /> : null}
      </Dialog>
      <Dialog name="inner" open={innerOpen} tabIndex={-1}>
        <button id="save" disabled={saveDisabled} />
      </Dialog>
    </>
  );

  it('moves focus only for the top one', async () => {
    await render(nested(false));
    await focus('opener');
    await render(nested(true));
    await focus('save');
    await render(nested(true, true));
    expect(focused()).toBe('inner');
  });

  it('returns focus to the opener in the lower one', async () => {
    await render(nested(false));
    await focus('opener');
    await render(nested(true));
    await render(nested(false));
    expect(focused()).toBe('opener');
  });

  it('hands over to the lower one when the opener is gone', async () => {
    await render(nested(false));
    await focus('opener');
    await render(nested(true));
    await render(nested(false, false, false));
    expect(focused()).toBe('outer');
  });
});

describe('a roving menu inside a trap', () => {
  function Menu(): ReactNode {
    const [items, setItems] = useState(['one', 'two']);
    useEffect(() => {
      const removeLast = () => {
        setItems(['one']);
      };
      document.addEventListener('remove-last', removeLast);
      return () => {
        document.removeEventListener('remove-last', removeLast);
      };
    }, []);
    const { itemProps } = useRovingMenu({ active: true, options: items.map(() => ({})) });
    const containerRef = useRef<HTMLDivElement>(null);
    useFocusTrap({ active: true, containerRef });
    return (
      <div ref={containerRef} id="menu" role="menu" tabIndex={-1}>
        {items.map((item, index) => {
          const { onKeyDown, ref, tabIndex } = itemProps(index);
          return (
            <button
              key={item}
              ref={ref}
              id={item}
              role="menuitem"
              tabIndex={tabIndex}
              onKeyDown={onKeyDown}
            />
          );
        })}
      </div>
    );
  }

  it('focuses the new active item when the focused one is removed', async () => {
    await render(<Menu />);
    await focus('two');
    vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', false);
    document.dispatchEvent(new Event('remove-last'));
    await vi.waitFor(() => {
      expect(document.getElementById('two')).toBeNull();
    });
    await nextTask();
    expect(focused()).toBe('one');
  });
});
