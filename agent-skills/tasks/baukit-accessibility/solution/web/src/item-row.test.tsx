// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';

import { ItemRow } from './item-row';

afterEach(cleanup);

it('announces a refused name on the field', () => {
  render(<ItemRow name="Milk" onRename={() => false} onDelete={vi.fn()} />);
  fireEvent.click(screen.getByRole('button', { name: 'Save' }));
  expect(screen.getByRole('alert').textContent).toContain('cannot be saved');
  expect(screen.getByLabelText('Name').getAttribute('aria-invalid')).toBe('true');
});

it('names the delete button after its item', () => {
  const onDelete = vi.fn();
  render(<ItemRow name="Milk" onRename={() => true} onDelete={onDelete} />);
  fireEvent.click(screen.getByRole('button', { name: 'Delete Milk' }));
  expect(onDelete).toHaveBeenCalledOnce();
});
