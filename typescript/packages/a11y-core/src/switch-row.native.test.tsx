import { fireEvent, render, screen, userEvent } from '@testing-library/react-native';
import { Platform } from 'react-native';

import { SwitchRow, type SwitchRowProps } from './switch-row.js';

const colors = {
  on: { track: '#1a237e', knob: '#ffffff' },
  off: { track: '#767676', knob: '#000000' },
};

async function renderRow(props: Partial<SwitchRowProps> = {}): Promise<jest.Mock> {
  const onChange = jest.fn();
  await render(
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

const nativeSwitch = () => {
  const [, native] = screen.getAllByRole('switch', { includeHiddenElements: true });
  if (native === undefined) throw new Error('the row has no native switch');
  return native;
};

afterEach(() => {
  jest.restoreAllMocks();
});

test('a tap on the label asks once for the other value', async () => {
  const onChange = await renderRow();

  await userEvent.press(screen.getByText('Weekly summary'));

  expect(onChange.mock.calls).toEqual([[true]]);
});

test('a row that is on asks for off', async () => {
  const onChange = await renderRow({ value: true });

  await userEvent.press(row());

  expect(onChange.mock.calls).toEqual([[false]]);
});

test('a screen reader gets one element with label, state and hint', async () => {
  await renderRow({ value: true, hint: 'Sent on Mondays' });

  expect(screen.getAllByRole('switch')).toEqual([row()]);
  expect(row()).toBeChecked();
  expect(row()).toBeEnabled();
  expect(row().props['accessibilityHint']).toBe('Sent on Mondays');
  expect(screen.getByText('Sent on Mondays')).toBeOnTheScreen();
});

test('a disabled row says so and ignores a tap', async () => {
  const onChange = await renderRow({ disabled: true });

  await userEvent.press(row());

  expect(row()).toBeDisabled();
  expect(onChange).not.toHaveBeenCalled();
});

test('a pending change is busy and cannot be toggled again', async () => {
  const onChange = await renderRow({ pending: true });

  await userEvent.press(row());
  await fireEvent(nativeSwitch(), 'change', { nativeEvent: { value: true } });

  expect(onChange).not.toHaveBeenCalled();
  expect(row()).toBeBusy();
  expect(row()).toBeEnabled();
  expect(row()).not.toBeChecked();
});

test.each([
  ['ios', 44],
  ['android', 48],
] as const)('the row on %s is at least %d high and its label wraps', async (os, height) => {
  jest.replaceProperty(Platform, 'OS', os);
  await renderRow();

  expect(row()).toHaveStyle({ flexDirection: 'row', minHeight: height });
  expect(screen.getByText('Weekly summary').props['numberOfLines']).toBeUndefined();
});

test('the native switch takes no touches and has the given colors', async () => {
  await renderRow({ value: true });

  expect(nativeSwitch().parent).toHaveStyle({ pointerEvents: 'none', flexShrink: 0 });
  expect(nativeSwitch().props).toMatchObject({
    value: true,
    thumbTintColor: '#ffffff',
    onTintColor: '#1a237e',
    tintColor: '#767676',
  });
});

test('a keyboard that reaches the native switch changes the value through the row', async () => {
  const onChange = await renderRow();

  await fireEvent(nativeSwitch(), 'change', { nativeEvent: { value: true } });

  expect(onChange.mock.calls).toEqual([[true]]);
});
