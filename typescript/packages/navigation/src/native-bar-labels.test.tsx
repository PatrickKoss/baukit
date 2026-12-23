import { fireEvent, render, screen, within } from '@testing-library/react-native';
import { StyleSheet, Text, type TextStyle, type ViewStyle } from 'react-native';

import { AppNavigation, useNavigationBarHeight, type NavigationTheme } from './native.js';

const nativeModules = jest.requireActual<typeof import('react-native')>('react-native');

const LETTER_WIDTH = { normal: 0.54, bold: 0.58 };
const HIDDEN = { includeHiddenElements: true };
const LABELS = ['Calendar', 'Workouts', 'Check-in Notes', 'Awards', 'Preferences'];
const typography = { fontFamily: 'ProductSans', activeFontWeight: '700' } as const;
const theme: NavigationTheme = {
  background: '#fff',
  text: '#111',
  muted: '#595959',
  danger: '#b3261e',
  activeBackground: '#dbe9f8',
  activeText: '#005fcc',
  ancestorText: '#004799',
  border: '#767676',
  focus: '#005fcc',
  radius: 4,
  spacing: 8,
  typography,
};

interface Phone {
  readonly width: number;
  readonly fontScale: number;
}

function Bar({ labels, active }: { readonly labels: readonly string[]; readonly active: number }) {
  return (
    <>
      <Text testID="reserved-height">{useNavigationBarHeight(0, theme)}</Text>
      <AppNavigation
        label="Primary"
        collapseLabel="Collapse"
        expandLabel="Expand"
        closeLabel="Close"
        items={labels.map((label, index) => ({
          id: String(index),
          label,
          href: `/${String(index)}`,
          icon: () => null,
        }))}
        pathname={`/${String(active)}`}
        theme={theme}
        onNavigate={jest.fn()}
      />
    </>
  );
}

type Rendered = ReturnType<typeof screen.getByText>;

function drawnSize(text: Rendered, { fontScale }: Phone): number {
  const { fontSize = 14 } = StyleSheet.flatten(text.props['style'] as TextStyle);
  return text.props['allowFontScaling'] === false ? fontSize : fontSize * fontScale;
}

/** The width that a phone gives this text on one line. */
function textWidth(text: Rendered, phone: Phone): number {
  const { fontWeight } = StyleSheet.flatten(text.props['style'] as TextStyle);
  const letter = LETTER_WIDTH[fontWeight === '700' ? 'bold' : 'normal'];
  return String(text.props['children']).length * letter * drawnSize(text, phone);
}

function sideSpace(target: Rendered): number {
  const {
    padding = 0,
    paddingHorizontal = padding,
    borderWidth = 0,
  } = StyleSheet.flatten(target.props['style'] as ViewStyle);
  return 2 * (Number(paddingHorizontal) + borderWidth);
}

/** What a phone draws. Entries without a width share the bar, or overflow a bar that scrolls. */
function drawnEntries(labels: readonly string[], phone: Phone) {
  const scrolls = screen.getByTestId('navigation-items').props['horizontal'] === true;
  const entries = labels.map((label, index) => {
    const section = screen.getByTestId(`navigation-section-${String(index)}`);
    const target = within(section).getByRole('link', { name: label });
    const text = within(section).getByText(label);
    const { width } = StyleSheet.flatten(section.props['style'] as ViewStyle);
    const needed = textWidth(text, phone) + sideSpace(target);
    return { label, width, needed, size: drawnSize(text, phone) };
  });
  const overflows = scrolls && entries.reduce((sum, { needed }) => sum + needed, 0) > phone.width;
  let right = 0;
  return entries.map(({ label, width, needed, size }) => {
    const free = overflows ? needed : phone.width / labels.length;
    const drawn = typeof width === 'number' ? width : free;
    right += drawn;
    return { label, right, width: drawn, size, complete: needed <= drawn };
  });
}

const layout = (width: number) => ({ nativeEvent: { layout: { x: 0, y: 0, width, height: 20 } } });

async function open(labels: readonly string[], phone: Phone, active = 0) {
  jest
    .spyOn(nativeModules, 'useWindowDimensions')
    .mockReturnValue({ ...phone, height: 800, scale: 2.625 });
  await render(<Bar labels={labels} active={active} />);
  for (const text of labels.flatMap((label) => screen.getAllByText(label, HIDDEN)))
    await fireEvent(text, 'layout', layout(textWidth(text, phone)));
  await fireEvent(screen.getByTestId('navigation-items'), 'layout', layout(phone.width));
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe.each([3, 4, 5])('a bar with %s entries', (count) => {
  const labels = LABELS.slice(0, count);

  it.each(
    [320, 360, 411].flatMap((width) => [1, 1.3, 1.8, 2].map((fontScale) => ({ width, fontScale }))),
  )('shows every entry at $width dp and font scale $fontScale', async (phone) => {
    await open(labels, phone, 2);
    const entries = drawnEntries(labels, phone);
    for (const { right, width, size } of entries) {
      expect(right).toBeLessThanOrEqual(phone.width + 0.01);
      expect(width).toBeGreaterThanOrEqual(44);
      expect(size).toBeGreaterThanOrEqual(11);
      expect(size).toBeLessThanOrEqual(11 * phone.fontScale);
    }
    expect(screen.getByTestId('primary-navigation')).toHaveStyle({
      minHeight: Number(screen.getByTestId('reserved-height').props['children']),
    });
  });
});

it('draws all labels in full, as large as they fit', async () => {
  const phone = { width: 411, fontScale: 2 };
  const labels = LABELS.slice(0, 4);
  await open(labels, phone, 2);
  const entries = drawnEntries(labels, phone);
  expect(entries.filter(({ complete }) => !complete)).toEqual([]);
  expect(entries[0]?.size).toBeGreaterThan(11 * 1.5);
});

it('follows the text size of the system while the labels fit', async () => {
  const phone = { width: 411, fontScale: 1.3 };
  await open(LABELS.slice(0, 4), phone);
  expect(drawnEntries(LABELS.slice(0, 4), phone)[0]?.size).toBeCloseTo(11 * 1.3);
});

it('keeps the size and place of the labels when another section opens', async () => {
  const phone = { width: 411, fontScale: 2 };
  const labels = LABELS.slice(0, 4);
  await open(labels, phone, 3);
  const before = drawnEntries(labels, phone).map(({ size, right }) => ({ size, right }));
  await screen.rerender(<Bar labels={labels} active={2} />);
  expect(drawnEntries(labels, phone).map(({ size, right }) => ({ size, right }))).toEqual(before);
});

it('shortens only the longest labels when not even the normal size fits', async () => {
  const phone = { width: 320, fontScale: 2 };
  const labels = ['Home', 'Breathing exercises', 'Notes', 'Conversations and groups', 'Me'];
  await open(labels, phone);
  const entries = drawnEntries(labels, phone);
  expect(entries.map(({ size }) => size)).toEqual([11, 11, 11, 11, 11]);
  expect(entries.filter(({ complete }) => !complete).map(({ label }) => label)).toEqual([
    'Breathing exercises',
    'Conversations and groups',
  ]);
});

it('gives all entries the same width when their labels fit', async () => {
  const phone = { width: 360, fontScale: 1 };
  await open(['Home', 'Notes', 'Me'], phone);
  const widths = drawnEntries(['Home', 'Notes', 'Me'], phone).map(({ width }) => width);
  expect(widths).toEqual([120, 120, 120]);
});
