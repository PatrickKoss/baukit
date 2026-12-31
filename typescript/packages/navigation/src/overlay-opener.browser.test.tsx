import { useFocusTrap, useInert } from '@baukit/a11y-core/web';
import { useRef, useState, type FunctionComponent, type RefObject } from 'react';
import { createPortal } from 'react-dom';
import { createRoot } from 'react-dom/client';
import { expect, it } from 'vitest';
import { userEvent } from 'vitest/browser';

type UseOverlay = (
  containerRef: RefObject<HTMLElement | null>,
  onEscape: () => void,
) => ReturnType<typeof useFocusTrap>;

const useInertFirst: UseOverlay = (containerRef, onEscape) => {
  useInert(containerRef, true);
  return useFocusTrap({ active: true, containerRef, onEscape });
};

const useTrapFirst: UseOverlay = (containerRef, onEscape) => {
  const trap = useFocusTrap({ active: true, containerRef, onEscape });
  useInert(containerRef, true);
  return trap;
};

function appWith(useOverlay: UseOverlay): FunctionComponent {
  function Dialog({ onClose }: { readonly onClose: () => void }) {
    const containerRef = useRef<HTMLElement>(null);
    const { onKeyDown } = useOverlay(containerRef, onClose);
    return createPortal(
      <section ref={containerRef} role="dialog" tabIndex={-1} onKeyDown={onKeyDown}>
        <button>Answer</button>
      </section>,
      document.body,
    );
  }
  return function App() {
    const [open, setOpen] = useState(false);
    return (
      <main>
        <button>Other</button>
        <button
          onClick={() => {
            setOpen(true);
          }}
        >
          Open
        </button>
        {open ? (
          <Dialog
            onClose={() => {
              setOpen(false);
            }}
          />
        ) : null}
      </main>
    );
  };
}

const focusedText = () => document.activeElement?.textContent;

it.each([
  ['useInert', useInertFirst],
  ['useFocusTrap', useTrapFirst],
])('returns focus to the opener when the dialog calls %s first', async (_first, useOverlay) => {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const App = appWith(useOverlay);
  try {
    root.render(<App />);
    await expect.poll(() => host.querySelectorAll('button').length).toBe(2);
    const opener = host.querySelectorAll('button')[1];
    for (let round = 0; round < 2; round += 1) {
      opener?.focus();
      await userEvent.keyboard('{Enter}');
      await expect.poll(focusedText).toBe('Answer');
      await userEvent.keyboard('{Escape}');
      await expect.poll(() => document.querySelector('[role="dialog"]')).toBeNull();
      await expect.poll(focusedText).toBe('Open');
    }
  } finally {
    root.unmount();
    host.remove();
  }
});
