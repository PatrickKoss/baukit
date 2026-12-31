import { useFocusTrap, useInert } from '@baukit/a11y-core/web';
import { useRef, useState, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it } from 'vitest';
import { userEvent } from 'vitest/browser';

type Change = 'disabled' | 'hidden' | 'removed' | 'replaced';

interface DialogProps {
  readonly name: string;
  readonly change: Change;
  readonly tabIndex: number | undefined;
  readonly onClose: () => void;
  readonly container?: Element;
  readonly children?: ReactNode;
}

/** A form whose save button changes while the request it starts is open. */
function Dialog({
  name,
  change,
  tabIndex,
  onClose,
  container = document.body,
  children,
}: DialogProps): ReactNode {
  const containerRef = useRef<HTMLElement>(null);
  const [saving, setSaving] = useState(false);
  useInert(containerRef, true);
  const { onKeyDown } = useFocusTrap({ active: true, containerRef, onEscape: onClose });
  const is = (expected: Change) => saving && change === expected;
  return createPortal(
    <section
      ref={containerRef}
      role="dialog"
      aria-label={name}
      tabIndex={tabIndex}
      onKeyDown={onKeyDown}
    >
      <input aria-label={`${name} title`} />
      {is('removed') ? null : (
        <button
          key={is('replaced') ? 'saving' : 'save'}
          disabled={is('disabled')}
          style={is('hidden') ? { display: 'none' } : undefined}
          onClick={() => {
            setSaving(true);
          }}
        >
          Save {name}
        </button>
      )}
      <button
        onClick={() => {
          setSaving(false);
        }}
      >
        Answer {name}
      </button>
      {children}
    </section>,
    container,
  );
}

function App({
  change,
  tabIndex,
  innerContainer,
}: Pick<DialogProps, 'change' | 'tabIndex'> & { readonly innerContainer?: Element }): ReactNode {
  const [outerOpen, setOuterOpen] = useState(false);
  const [innerOpen, setInnerOpen] = useState(false);
  return (
    <main>
      <button
        onClick={() => {
          setOuterOpen(true);
        }}
      >
        Open outer
      </button>
      {outerOpen ? (
        <Dialog
          name="outer"
          change={change}
          tabIndex={tabIndex}
          onClose={() => {
            setOuterOpen(false);
          }}
        >
          <button
            onClick={() => {
              setInnerOpen(true);
            }}
          >
            Open inner
          </button>
        </Dialog>
      ) : null}
      {innerOpen ? (
        <Dialog
          name="inner"
          change={change}
          tabIndex={tabIndex}
          {...(innerContainer === undefined ? {} : { container: innerContainer })}
          onClose={() => {
            setInnerOpen(false);
          }}
        />
      ) : null}
    </main>
  );
}

let root: Root;
let host: HTMLDivElement;

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  root.unmount();
  host.remove();
});

function button(name: string): HTMLButtonElement {
  const found = [...document.querySelectorAll('button')].find(
    ({ textContent }) => textContent === name,
  );
  if (found === undefined) throw new Error(`no button ${name}`);
  return found;
}

const dialogs = () =>
  [...document.querySelectorAll('[role="dialog"]')].map((dialog) =>
    dialog.getAttribute('aria-label'),
  );

function focusedName(): string | null | undefined {
  const active = document.activeElement;
  return active instanceof HTMLButtonElement
    ? active.textContent
    : active?.getAttribute('aria-label');
}

const expectFocus = (name: string) => expect.poll(focusedName).toBe(name);

/** Browsers move focus off an unavailable element with the next frame. */
async function settle(): Promise<void> {
  for (let frame = 0; frame < 3; frame += 1) {
    await new Promise((resolve) => requestAnimationFrame(resolve));
  }
}

async function pressButton(name: string): Promise<void> {
  button(name).focus();
  await userEvent.keyboard('{Enter}');
  await settle();
}

async function openOuter(
  change: Change,
  tabIndex?: number,
  innerContainer?: Element,
): Promise<void> {
  root.render(
    <App
      change={change}
      tabIndex={tabIndex}
      {...(innerContainer === undefined ? {} : { innerContainer })}
    />,
  );
  await expect.poll(() => document.querySelector('main')).not.toBeNull();
  await pressButton('Open outer');
  await expectFocus('outer title');
}

it.each<Change>(['disabled', 'replaced', 'removed', 'hidden'])(
  'closes on Escape after the focused button was %s',
  async (change) => {
    await openOuter(change, -1);
    await pressButton('Save outer');
    await expectFocus('outer');

    await userEvent.keyboard('{Escape}');
    await expect.poll(dialogs).toEqual([]);
    await expectFocus('Open outer');
  },
);

it('closes on Escape when the dialog has no tabindex', async () => {
  await openOuter('disabled');
  await pressButton('Save outer');
  await expectFocus('outer');

  await userEvent.keyboard('{Escape}');
  await expect.poll(dialogs).toEqual([]);
});

it('returns focus to the button when it is enabled again', async () => {
  await openOuter('disabled', -1);
  await pressButton('Save outer');
  await expectFocus('outer');

  button('Answer outer').click();
  await expectFocus('Save outer');
});

it('keeps Tab inside the dialog after the focused button was replaced', async () => {
  await openOuter('replaced', -1);
  await pressButton('Save outer');
  await expectFocus('outer');

  await userEvent.keyboard('{Tab}');
  await expectFocus('outer title');
  await userEvent.keyboard('{Tab}');
  await expectFocus('Save outer');
});

it.each<Change>(['disabled', 'replaced'])(
  'closes only the top dialog when its focused button was %s',
  async (change) => {
    await openOuter(change, -1);
    await pressButton('Open inner');
    await expectFocus('inner title');
    await pressButton('Save inner');
    await expectFocus('inner');

    await userEvent.keyboard('{Escape}');
    await expect.poll(dialogs).toEqual(['outer']);
    await expectFocus('Open inner');

    await userEvent.keyboard('{Escape}');
    await expect.poll(dialogs).toEqual([]);
  },
);

it('gives focus to a dialog whose container was in the page before the dialog below opened', async () => {
  const container = document.createElement('div');
  document.body.append(container);
  try {
    await openOuter('disabled', -1, container);
    await pressButton('Open inner');
    await expectFocus('inner title');
    await userEvent.click(button('Save inner'));
    await expectFocus('inner');

    await userEvent.keyboard('{Escape}');
    await expect.poll(dialogs).toEqual(['outer']);
    await expectFocus('Open inner');
  } finally {
    root.render(null);
    await expect.poll(dialogs).toEqual([]);
    container.remove();
  }
});
