// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';

import { SwitchRow, type SwitchRowProps } from './switch-row.js';

vi.mock('react-native', async () => vi.importActual('react-native-web'));

const colors = {
  on: { track: '#1a237e', knob: '#ffffff' },
  off: { track: '#767676', knob: '#000000' },
};

function renderRow(props: Partial<SwitchRowProps> = {}) {
  const onChange = vi.fn<(value: boolean) => void>();
  render(
    <SwitchRow
      colors={colors}
      label="Weekly summary"
      onChange={onChange}
      value={false}
      {...props}
    />,
  );
  return onChange;
}

const row = () => screen.getByRole('switch', { name: 'Weekly summary' });

afterEach(cleanup);

it('has one control with its state, and the inner switch is out of the tab order', () => {
  renderRow({ value: true });

  expect(screen.getAllByRole('switch')).toEqual([row()]);
  expect(row().getAttribute('aria-checked')).toBe('true');
  expect(row().tabIndex).toBe(0);
  expect(row().querySelector('input')?.closest('[inert]')).not.toBeNull();
});

it('asks once for the other value when the label is clicked', () => {
  const onChange = renderRow();

  fireEvent.click(screen.getByText('Weekly summary'));

  expect(onChange.mock.calls).toEqual([[true]]);
});

it('describes the row with its hint', () => {
  renderRow({ hint: 'Sent on Mondays' });

  const id = row().getAttribute('aria-describedby') ?? '';
  expect(document.getElementById(id)?.textContent).toBe('Sent on Mondays');
});

it('changes with Space, once while the key is held, and the page does not scroll', () => {
  const onChange = renderRow();

  expect(fireEvent.keyDown(row(), { key: ' ' })).toBe(false);
  expect(fireEvent.keyDown(row(), { key: ' ', repeat: true })).toBe(false);
  fireEvent.keyDown(row(), { key: 'a' });

  expect(onChange.mock.calls).toEqual([[true]]);
});

it('changes once with Enter', () => {
  const onChange = renderRow();

  fireEvent.keyDown(row(), { key: 'Enter' });
  fireEvent.keyUp(row(), { key: 'Enter' });

  expect(onChange.mock.calls).toEqual([[true]]);
});

it('ignores a click and Space while it is disabled', () => {
  const onChange = renderRow({ disabled: true });

  fireEvent.click(row());
  fireEvent.keyDown(row(), { key: ' ' });

  expect(row().getAttribute('aria-disabled')).toBe('true');
  expect(onChange).not.toHaveBeenCalled();
});

it('stays in the tab order and ignores a click and Space while a change is pending', () => {
  const onChange = renderRow({ pending: true });

  fireEvent.click(row());
  fireEvent.keyDown(row(), { key: ' ' });

  expect(row().getAttribute('aria-busy')).toBe('true');
  expect(row().tabIndex).toBe(0);
  expect(onChange).not.toHaveBeenCalled();
});
