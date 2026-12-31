// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { useState, type ReactElement } from 'react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import { Dialog } from './dialog.js';

vi.mock('react-native', async () => vi.importActual('react-native-web'));

const closed = vi.fn<(name: string) => void>();

function Page(): ReactElement {
  const [isFormOpen, setFormOpen] = useState(false);
  const [isQuestionOpen, setQuestionOpen] = useState(false);
  return (
    <>
      <button
        onClick={() => {
          setFormOpen(true);
        }}
      >
        Change
      </button>
      <Dialog
        label="Form"
        onClose={() => {
          closed('Form');
          setFormOpen(false);
        }}
        visible={isFormOpen}
      >
        <button
          onClick={() => {
            setQuestionOpen(true);
          }}
        >
          Cancel
        </button>
        <Dialog
          label="Question"
          nested
          onClose={() => {
            closed('Question');
            setQuestionOpen(false);
          }}
          visible={isQuestionOpen}
        >
          <button>Discard</button>
        </Dialog>
      </Dialog>
    </>
  );
}

const button = (name: string) => screen.getByRole('button', { name });

function click(name: string): void {
  button(name).focus();
  fireEvent.click(button(name));
  settle();
}

function settle(): void {
  act(() => {
    vi.runOnlyPendingTimers();
  });
}

function pressEscape(): void {
  const target = document.activeElement ?? document.body;
  fireEvent.keyDown(target, { key: 'Escape' });
  fireEvent.keyUp(document.activeElement ?? document.body, { key: 'Escape' });
  settle();
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  closed.mockReset();
});

it('is one named dialog, and Escape gives the focus back to its button', () => {
  render(<Page />);
  click('Change');

  expect(screen.getAllByRole('dialog')).toEqual([screen.getByRole('dialog', { name: 'Form' })]);
  expect(document.activeElement).toBe(button('Cancel'));

  pressEscape();
  expect(screen.queryByRole('dialog')).toBeNull();
  expect(document.activeElement).toBe(button('Change'));
});

it('closes only the nested question with Escape', () => {
  render(<Page />);
  click('Change');
  click('Cancel');
  expect(document.activeElement).toBe(button('Discard'));

  pressEscape();

  expect(closed.mock.calls).toEqual([['Question']]);
  expect(document.activeElement).toBe(button('Cancel'));
});
