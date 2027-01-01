import { act, fireEvent, render, screen, within } from '@testing-library/react-native';
import {
  AccessibilityInfo,
  Platform,
  StyleSheet,
  Text,
  type StyleProp,
  type ViewStyle,
} from 'react-native';
import {
  AppNavigation,
  useNavigationBarHeight,
  SectionPicker,
  type NavigationIcon,
  type NavigationTheme,
  type NavigationTypography,
} from './native.js';
import { getNavigationBarHeight, type NavigationItem } from './index.js';

// Resolve lazy native modules during setup, before Jest starts each test's timer.
const nativeModules = jest.requireActual<typeof import('react-native')>('react-native');
for (const name of [
  'AccessibilityInfo',
  'Image',
  'Modal',
  'Pressable',
  'ScrollView',
  'Text',
  'View',
  'useWindowDimensions',
]) {
  Reflect.get(nativeModules, name);
}

afterEach(() => {
  jest.restoreAllMocks();
});

const labels = {
  label: 'Primary',
  collapseLabel: 'Collapse navigation',
  expandLabel: 'Expand navigation',
  closeLabel: 'Close',
};

const icon: NavigationIcon = ({ active }) => <Text>{active ? 'filled' : 'outline'}</Text>;
const section: NavigationItem<string, NavigationIcon> = {
  id: 'progress',
  label: 'Progress',
  href: '/progress',
  icon,
  children: [
    { id: 'overview', label: 'Overview', href: '/progress', icon },
    { id: 'history', label: 'History', href: '/progress/history', icon },
  ],
};
const items = [{ id: 'home', label: 'Home', href: '/', icon }, section];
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
};
const profile = { label: 'Account', initials: 'AB', href: '/profile' };
const event = () => ({ nativeEvent: {}, preventDefault: jest.fn() });

it('keeps keyboard focus visible on active navigation, picker and menu entries', async () => {
  await render(
    <>
      <AppNavigation
        {...labels}
        items={items}
        width={1024}
        pathname="/progress/history"
        theme={theme}
        onNavigate={jest.fn()}
      />
      <SectionPicker
        closeLabel={labels.closeLabel}
        item={section}
        pathname="/progress/history"
        theme={theme}
        onNavigate={jest.fn()}
      />
    </>,
  );
  const active = screen.getByRole('link', { name: 'History' });
  await fireEvent(active, 'focus', event());
  expect(active).toHaveStyle({
    borderWidth: 3,
    borderColor: theme.activeText,
    backgroundColor: theme.activeBackground,
  });
  await fireEvent(active, 'blur', event());
  expect(active).toHaveStyle({ borderColor: 'transparent' });
  const picker = screen.getByRole('button', { name: 'Progress, History' });
  await fireEvent(picker, 'focus', event());
  expect(picker).toHaveStyle({ borderWidth: 3, borderColor: theme.focus });
  await fireEvent(picker, 'blur', event());
  expect(picker).toHaveStyle({ borderColor: theme.border });
  await fireEvent.press(picker, event());
  const entry = screen.getByRole('menuitem', { name: 'History' });
  await fireEvent(entry, 'focus', event());
  expect(entry).toHaveStyle({ borderWidth: 3, borderColor: theme.activeText });
  await fireEvent(entry, 'blur', event());
  expect(entry).toHaveStyle({ borderColor: 'transparent' });
});

it('shows an active disclosure with its selected child directly inside its section', async () => {
  const navigate = jest.fn();
  await render(
    <AppNavigation
      {...labels}
      items={items}
      profile={profile}
      width={1024}
      pathname="/progress/history"
      theme={theme}
      onNavigate={navigate}
    />,
  );
  expect(screen.getByRole('button', { name: 'Progress' })).toHaveProp('accessibilityState', {
    expanded: true,
    selected: true,
  });
  expect(screen.getByRole('link', { name: 'History' })).toHaveProp('accessibilityState', {
    selected: true,
  });
  expect(screen.getByRole('button', { name: 'Progress' })).toHaveStyle({
    backgroundColor: theme.background,
  });
  expect(
    within(screen.getByRole('button', { name: 'Progress' })).getByText('Progress'),
  ).toHaveStyle({
    color: theme.ancestorText,
    fontWeight: '400',
  });
  expect(screen.getByRole('link', { name: 'History' })).toHaveStyle({
    backgroundColor: theme.activeBackground,
  });
  expect(within(screen.getByRole('link', { name: 'History' })).getByText('History')).toHaveStyle({
    color: theme.activeText,
    fontWeight: '700',
  });
  for (const target of [
    screen.getByRole('button', { name: 'Progress' }),
    screen.getByRole('link', { name: 'History' }),
  ]) {
    expect(within(target).getByText('filled', { includeHiddenElements: true })).toBeOnTheScreen();
  }
  expect([
    within(screen.getByTestId('navigation-section-progress')).getByRole('link', {
      name: 'History',
    }),
  ]).toContain(screen.getByRole('link', { name: 'History' }));
  await fireEvent.press(screen.getByRole('button', { name: 'Progress' }), event());
  expect(screen.queryByRole('link', { name: 'History' })).toBeNull();
  expect(navigate).not.toHaveBeenCalled();
  await fireEvent.press(screen.getByRole('link', { name: 'Home' }), event());
  expect(navigate).toHaveBeenCalledWith('/');
});
it('expands a collapsed rail, opens its group and notifies the caller', async () => {
  const changed = jest.fn();
  await render(
    <AppNavigation
      {...labels}
      items={items}
      width={1024}
      pathname="/"
      theme={theme}
      onNavigate={jest.fn()}
      defaultCollapsed
      onCollapsedChange={changed}
    />,
  );
  expect(screen.queryByText('Progress')).toBeNull();
  await fireEvent.press(screen.getByRole('button', { name: 'Progress' }), event());
  expect(changed).toHaveBeenCalledWith(false);
  expect(screen.getByRole('button', { name: 'Progress' })).toHaveProp('accessibilityState', {
    expanded: true,
    selected: false,
  });
  expect(screen.getByRole('link', { name: 'History' })).toBeOnTheScreen();
  await fireEvent.press(screen.getByRole('button', { name: 'Collapse navigation' }), event());
  expect(changed).toHaveBeenLastCalledWith(true);
  expect(screen.queryByText('Progress')).toBeNull();
});
it('fills the active parent only while the rail is collapsed', async () => {
  await render(
    <AppNavigation
      {...labels}
      items={items}
      width={1024}
      pathname="/progress/history"
      theme={theme}
      onNavigate={jest.fn()}
      defaultCollapsed
    />,
  );
  const parent = screen.getByRole('button', { name: 'Progress' });
  expect(parent).toHaveStyle({ backgroundColor: theme.activeBackground });
  expect(screen.queryByRole('link', { name: 'History' })).toBeNull();
  await fireEvent.press(parent, event());
  expect(parent).toHaveStyle({ backgroundColor: theme.background });
  expect(screen.getByRole('link', { name: 'History' })).toHaveStyle({
    backgroundColor: theme.activeBackground,
  });
});
it('fills an active main item without children', async () => {
  await render(
    <AppNavigation
      {...labels}
      items={items}
      width={1024}
      pathname="/"
      theme={theme}
      onNavigate={jest.fn()}
    />,
  );
  const home = screen.getByRole('link', { name: 'Home' });
  expect(home).toHaveStyle({ backgroundColor: theme.activeBackground, borderColor: 'transparent' });
  expect(within(home).getByText('Home')).toHaveStyle({
    color: theme.activeText,
    fontWeight: '700',
  });
});
it('respects controlled collapse and route changes', async () => {
  const changed = jest.fn();
  const props = { items, width: 1024, theme, onNavigate: jest.fn(), onCollapsedChange: changed };
  const view = await render(<AppNavigation {...labels} {...props} collapsed pathname="/" />);
  await fireEvent.press(screen.getByRole('button', { name: 'Progress' }), event());
  expect(changed).toHaveBeenCalledWith(false);
  expect(screen.queryByText('Progress')).toBeNull();
  await view.rerender(
    <AppNavigation {...labels} {...props} collapsed={false} pathname="/progress/history" />,
  );
  expect(screen.getByRole('link', { name: 'History' })).toHaveProp('accessibilityState', {
    selected: true,
  });
});
it.each([320, 1023])(
  'rotates active bottom tabs and navigates inactive tabs to the root at %i',
  async (width) => {
    const navigate = jest.fn();
    const view = await render(
      <AppNavigation
        {...labels}
        items={items}
        width={width}
        pathname="/progress"
        theme={theme}
        onNavigate={navigate}
      />,
    );
    expect(screen.getByRole('link', { name: 'Progress' })).toHaveStyle({
      backgroundColor: theme.activeBackground,
    });
    await fireEvent.press(screen.getByRole('link', { name: 'Progress' }), event());
    expect(navigate).toHaveBeenLastCalledWith('/progress/history');
    await view.rerender(
      <AppNavigation
        {...labels}
        items={items}
        width={width}
        pathname="/progress/history"
        theme={theme}
        onNavigate={navigate}
      />,
    );
    await fireEvent.press(screen.getByRole('link', { name: 'Progress' }), event());
    expect(navigate).toHaveBeenLastCalledWith('/progress');
    await fireEvent.press(screen.getByRole('link', { name: 'Home' }), event());
    expect(navigate).toHaveBeenLastCalledWith('/');
  },
);
it.each([320, 1024])('keeps profile last at %i', async (width) => {
  await render(
    <AppNavigation
      {...labels}
      items={items}
      profile={profile}
      width={width}
      pathname="/profile"
      theme={theme}
      onNavigate={jest.fn()}
    />,
  );
  const links = screen.getAllByRole('link');
  expect(links.at(-1)).toBe(screen.getByRole('link', { name: 'AB, Account' }));
  expect(links.at(-1)).toHaveProp('accessibilityState', { selected: true });
  expect(links.at(-1)).toHaveStyle({ backgroundColor: theme.activeBackground });
});
it.each([
  { metaKey: true },
  { ctrlKey: true },
  { shiftKey: true },
  { altKey: true },
  { button: 1 },
])('preserves modified web presses: %j', async (modifier) => {
  const navigate = jest.fn();
  await render(
    <AppNavigation
      {...labels}
      items={items}
      width={320}
      pathname="/"
      theme={theme}
      onNavigate={navigate}
    />,
  );
  const press = { nativeEvent: modifier, preventDefault: jest.fn() };
  await fireEvent.press(screen.getByRole('link', { name: 'Home' }), press);
  expect(navigate).not.toHaveBeenCalled();
  expect(press.preventDefault).not.toHaveBeenCalled();
});
it('uses roving tab stops for Arrow, Home and End', async () => {
  await render(
    <AppNavigation
      {...labels}
      items={items}
      profile={profile}
      width={1024}
      pathname="/"
      theme={theme}
      onNavigate={jest.fn()}
    />,
  );
  const key = (value: string) => ({ nativeEvent: { key: value }, preventDefault: jest.fn() });
  expect(screen.getByRole('link', { name: 'Home' })).toHaveProp('tabIndex', 0);
  await fireEvent(screen.getByRole('link', { name: 'Home' }), 'keyDown', key('ArrowDown'));
  expect(screen.getByRole('button', { name: 'Progress' })).toHaveProp('tabIndex', 0);
  await fireEvent(screen.getByRole('button', { name: 'Progress' }), 'keyDown', key('End'));
  expect(screen.getByRole('link', { name: 'AB, Account' })).toHaveProp('tabIndex', 0);
  await fireEvent(screen.getByRole('link', { name: 'AB, Account' }), 'keyDown', key('Home'));
  expect(screen.getByRole('link', { name: 'Home' })).toHaveProp('tabIndex', 0);
});
it.each([320, 1024])(
  'keeps every entry pressable for a switch or a keyboard on a phone at width %s',
  async (width) => {
    const original = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
    Object.defineProperty(globalThis, 'navigator', {
      configurable: true,
      value: { product: 'ReactNative' },
    });
    try {
      await render(
        <AppNavigation
          {...labels}
          items={items}
          profile={profile}
          width={width}
          pathname="/"
          theme={theme}
          onNavigate={jest.fn()}
        />,
      );
      for (const entry of [
        screen.getByRole('link', { name: 'Home' }),
        screen.getByRole(width === 320 ? 'link' : 'button', { name: 'Progress' }),
        screen.getByRole('link', { name: 'AB, Account' }),
      ]) {
        expect(entry).toHaveProp('tabIndex', 0);
      }
    } finally {
      if (original === undefined) Reflect.deleteProperty(globalThis, 'navigator');
      else Object.defineProperty(globalThis, 'navigator', original);
    }
  },
);
it('opens a profile menu, runs an entry and closes', async () => {
  jest.replaceProperty(Platform, 'OS', 'android');
  const action = jest.fn();
  await render(
    <AppNavigation
      {...labels}
      items={items}
      width={320}
      pathname="/"
      theme={theme}
      onNavigate={jest.fn()}
      profile={{
        label: 'Account',
        initials: 'AB',
        menu: [{ id: 'signout', label: 'Sign out', onSelect: action }],
      }}
    />,
  );
  await fireEvent.press(screen.getByRole('button', { name: 'AB, Account' }), event());
  expect(screen.getByRole('menuitem', { name: 'Sign out' })).toBeOnTheScreen();
  await fireEvent.press(screen.getByRole('menuitem', { name: 'Sign out' }), event());
  await act(async () => {
    await new Promise<void>((resolve) =>
      requestAnimationFrame(() => {
        resolve();
      }),
    );
  });
  expect(action).toHaveBeenCalledTimes(1);
  expect(screen.queryByRole('menuitem')).toBeNull();
});
it.each([undefined, false, true])(
  'navigates to a section subpage with replace=%s',
  async (replace) => {
    jest.replaceProperty(Platform, 'OS', 'android');
    const navigate = jest.fn();
    await render(
      <SectionPicker
        closeLabel={labels.closeLabel}
        item={section}
        pathname="/progress"
        theme={theme}
        onNavigate={navigate}
        {...(replace === undefined ? {} : { replace })}
      />,
    );
    await fireEvent.press(screen.getByRole('button', { name: 'Progress, Overview' }), event());
    await fireEvent.press(screen.getByRole('menuitem', { name: 'History' }), event());
    await act(async () => {
      await new Promise<void>((resolve) =>
        requestAnimationFrame(() => {
          resolve();
        }),
      );
    });
    if (replace === true) {
      expect(navigate).toHaveBeenCalledWith('/progress/history', { replace: true });
    } else {
      expect(navigate).toHaveBeenCalledWith('/progress/history');
    }
    expect(navigate).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole('menuitem')).toBeNull();
  },
);
it('skips disabled menu entries with the keyboard and dismisses with Escape', async () => {
  const action = jest.fn();
  await render(
    <AppNavigation
      {...labels}
      items={items}
      width={320}
      pathname="/"
      theme={theme}
      onNavigate={jest.fn()}
      profile={{
        label: 'Account',
        initials: 'AB',
        menu: [
          { id: 'settings', label: 'Settings', href: '/settings' },
          { id: 'disabled', label: 'Unavailable', href: '/unavailable', disabled: true },
          { id: 'signout', label: 'Sign out', onSelect: action },
        ],
      }}
    />,
  );
  const key = (value: string) => ({
    nativeEvent: { key: value },
    preventDefault: jest.fn(),
    stopPropagation: jest.fn(),
  });
  await fireEvent.press(screen.getByRole('button', { name: 'AB, Account' }), event());
  expect(screen.getByRole('menuitem', { name: 'Unavailable' })).toBeDisabled();
  await fireEvent(screen.getByRole('menuitem', { name: 'Settings' }), 'keyDown', key('ArrowDown'));
  expect(screen.getByRole('menuitem', { name: 'Sign out' })).toHaveProp('tabIndex', 0);
  await fireEvent(screen.getByTestId('navigation-menu'), 'keyDown', key('Escape'));
  expect(screen.queryByTestId('navigation-menu')).toBeNull();
  expect(action).not.toHaveBeenCalled();
  expect(screen.getByRole('button', { name: 'AB, Account' })).toHaveProp('accessibilityState', {
    selected: false,
    expanded: false,
  });
});

it('marks the current section picker entry selected and highlights it', async () => {
  await render(
    <SectionPicker
      closeLabel="Schließen"
      item={section}
      pathname="/progress/history?tab=recent"
      theme={theme}
      onNavigate={jest.fn()}
    />,
  );
  await fireEvent.press(screen.getByRole('button', { name: 'Progress, History' }), event());
  const current = screen.getByRole('menuitem', { name: 'History', selected: true });
  expect(current).toHaveStyle({ backgroundColor: theme.activeBackground });
  expect(within(current).getByText('History')).toHaveStyle({
    color: theme.activeText,
    fontWeight: '700',
  });
  expect(screen.getByRole('menuitem', { name: 'Overview' })).toHaveProp('accessibilityState', {
    disabled: false,
    selected: false,
  });
  const close = screen.getByRole('button', { name: 'Schließen' });
  expect(within(close).getByText('Schließen')).toBeOnTheScreen();
  await fireEvent.press(close, event());
  expect(screen.queryByRole('menuitem')).toBeNull();
});
it('marks only the most-specific profile entry selected and honors custom matches', async () => {
  const props = {
    ...labels,
    items,
    width: 320,
    theme,
    onNavigate: jest.fn(),
    profile: {
      label: 'Account',
      initials: 'AB',
      menu: [
        { id: 'settings', label: 'App settings', href: '/settings' },
        {
          id: 'profile-data',
          label: 'Profile and data',
          href: '/settings/profile?tab=data',
          matches: (path: string) =>
            path.startsWith('/alias') || path.startsWith('/settings/profile'),
        },
      ],
    },
  };
  const { rerender } = await render(<AppNavigation {...props} pathname="/settings/profile" />);
  await fireEvent.press(screen.getByRole('button', { name: 'AB, Account' }), event());
  const current = screen.getByRole('menuitem', { name: 'Profile and data', selected: true });
  expect(current).toHaveStyle({ backgroundColor: theme.activeBackground });
  expect(within(current).getByText('Profile and data')).toHaveStyle({
    color: theme.activeText,
    fontWeight: '700',
  });
  expect(screen.getByRole('menuitem', { name: 'App settings' })).toHaveProp('accessibilityState', {
    disabled: false,
    selected: false,
  });
  await rerender(<AppNavigation {...props} pathname="/alias" />);
  expect(
    screen.getByRole('menuitem', { name: 'Profile and data', selected: true }),
  ).toBeOnTheScreen();
});
it.each(['android', 'ios'] as const)(
  'sizes every %s target to its platform minimum',
  async (platform) => {
    const original = Platform.OS;
    Platform.OS = platform;
    try {
      const minimum = platform === 'android' ? 48 : 44;
      const props = {
        ...labels,
        items,
        theme,
        onNavigate: jest.fn(),
        profile: {
          label: 'Account',
          initials: 'AB',
          menu: [
            { id: 'settings', label: 'Settings', href: '/settings' },
            { id: 'action', label: 'Action', onSelect: jest.fn() },
          ],
        },
      };
      const { rerender } = await render(
        <>
          <AppNavigation {...props} width={1024} pathname="/progress/history" />
          <SectionPicker
            closeLabel={labels.closeLabel}
            item={section}
            pathname="/progress/history"
            theme={theme}
            onNavigate={jest.fn()}
          />
        </>,
      );
      function expectTargets() {
        for (const role of ['button', 'link', 'menuitem'] as const) {
          for (const target of screen.queryAllByRole(role))
            expect(target).toHaveStyle({ minWidth: minimum, minHeight: minimum });
        }
      }
      expectTargets();
      await fireEvent.press(screen.getByRole('button', { name: 'AB, Account' }), event());
      expect(screen.getAllByRole('menuitem')).toHaveLength(2);
      expectTargets();
      await fireEvent.press(screen.getByRole('button', { name: labels.closeLabel }), event());
      await fireEvent.press(screen.getByRole('button', { name: 'Progress, History' }), event());
      expect(screen.getAllByRole('menuitem')).toHaveLength(2);
      expectTargets();
      await rerender(<AppNavigation {...props} width={320} pathname="/" />);
      expect(screen.getAllByRole('link')).toHaveLength(2);
      expectTargets();
    } finally {
      Platform.OS = original;
    }
  },
);

it('waits for Modal presentation before moving accessibility focus', async () => {
  const frames: FrameRequestCallback[] = [];
  const frame = jest.spyOn(globalThis, 'requestAnimationFrame').mockImplementation((callback) => {
    frames.push(callback);
    return frames.length;
  });
  const focus = jest.spyOn(AccessibilityInfo, 'setAccessibilityFocus').mockReturnValue(undefined);
  const handle = jest.spyOn(nativeModules, 'findNodeHandle').mockReturnValue(42);
  try {
    await render(
      <SectionPicker
        closeLabel="Close"
        item={section}
        pathname="/progress/history"
        theme={theme}
        onNavigate={jest.fn()}
      />,
    );
    await fireEvent.press(screen.getByRole('button', { name: 'Progress, History' }), event());
    await act(() => {
      for (const callback of frames) callback(0);
    });
    expect(focus).not.toHaveBeenCalled();
    const modal = screen.container.queryAll(
      (node) => typeof node.props['onShow'] === 'function',
    )[0];
    if (modal === undefined) throw new Error('Modal presentation callback is missing');
    await fireEvent(modal, 'show');
    expect(focus).toHaveBeenCalledTimes(1);
    expect(focus).toHaveBeenCalledWith(42);
    await fireEvent.press(screen.getByRole('button', { name: 'Close' }), event());
    expect(focus).toHaveBeenCalledTimes(2);
  } finally {
    frame.mockRestore();
    focus.mockRestore();
    handle.mockRestore();
  }
});
it('hides navigation behind the profile menu from screen readers and restores it on close', async () => {
  await render(
    <AppNavigation
      {...labels}
      items={items}
      width={320}
      pathname="/"
      theme={theme}
      onNavigate={jest.fn()}
      profile={{
        label: 'Account',
        initials: 'AB',
        menu: [{ id: 'settings', label: 'Settings', href: '/settings' }],
      }}
    />,
  );
  await fireEvent.press(screen.getByRole('button', { name: 'AB, Account' }), event());
  const background = screen.getByTestId('primary-navigation', { includeHiddenElements: true });
  expect(background).toHaveProp('accessibilityElementsHidden', true);
  expect(background).toHaveProp('importantForAccessibility', 'no-hide-descendants');
  expect(screen.queryByRole('link', { name: 'Home' })).toBeNull();
  expect(screen.getByRole('menuitem', { name: 'Settings' })).toBeOnTheScreen();
  await fireEvent.press(screen.getByRole('button', { name: 'Close' }), event());
  expect(background).not.toHaveProp('accessibilityElementsHidden', true);
  expect(screen.getByRole('link', { name: 'Home' })).toBeOnTheScreen();
});
it('hides the section picker behind its modal while keeping the selected entry accessible', async () => {
  await render(
    <SectionPicker
      closeLabel="Close"
      item={section}
      pathname="/progress/history"
      theme={theme}
      onNavigate={jest.fn()}
    />,
  );
  await fireEvent.press(screen.getByRole('button', { name: 'Progress, History' }), event());
  expect(screen.queryByRole('button', { name: 'Progress, History' })).toBeNull();
  expect(
    screen.getByRole('button', { name: 'Progress, History', includeHiddenElements: true }).parent,
  ).toHaveProp('importantForAccessibility', 'no-hide-descendants');
  expect(screen.getByRole('menuitem', { name: 'History', selected: true })).toHaveProp(
    'tabIndex',
    0,
  );
  await fireEvent.press(screen.getByRole('button', { name: 'Close' }), event());
  expect(screen.getByRole('button', { name: 'Progress, History' })).toBeOnTheScreen();
});

it.each([false, true])(
  'keeps the profile subtitle accessible when collapsed is %s',
  async (collapsed) => {
    await render(
      <AppNavigation
        {...labels}
        items={items}
        width={1024}
        pathname="/"
        theme={theme}
        collapsed={collapsed}
        onNavigate={jest.fn()}
        profile={{ label: 'Account', subtitle: 'Ada, syncing', initials: 'AD', href: '/profile' }}
      />,
    );
    expect(screen.getByRole('link', { name: 'AD, Account, Ada, syncing' })).toBeOnTheScreen();
    if (collapsed) expect(screen.queryByText('Ada, syncing')).toBeNull();
    else expect(screen.getByText('Ada, syncing')).toBeOnTheScreen();
  },
);

it('renders the profile subtitle in its menu and applies product typography', async () => {
  const themed: NavigationTheme = {
    ...theme,
    typography: {
      fontFamily: 'ProductSans',
      fontSize: 18,
      subtitleFontSize: 13,
      fontWeight: '500',
      activeFontWeight: '800',
      lineHeight: 24,
      letterSpacing: 0.5,
    },
  };
  await render(
    <AppNavigation
      {...labels}
      items={items}
      width={1024}
      pathname="/settings"
      theme={themed}
      onNavigate={jest.fn()}
      profile={{
        label: 'Account',
        subtitle: 'Ada, synced',
        initials: 'AD',
        menu: [{ id: 'settings', label: 'Settings', href: '/settings' }],
      }}
    />,
  );
  expect(screen.getByText('Home')).toHaveStyle({
    fontFamily: 'ProductSans',
    fontSize: 18,
    fontWeight: '500',
    lineHeight: 24,
    letterSpacing: 0.5,
  });
  expect(screen.getByText('Account')).toHaveStyle({ fontFamily: 'ProductSans', fontWeight: '800' });
  expect(screen.getByText('Ada, synced')).toHaveStyle({ fontFamily: 'ProductSans', fontSize: 13 });
  await fireEvent.press(screen.getByRole('button', { name: 'AD, Account, Ada, synced' }), event());
  expect(screen.getByTestId('navigation-menu')).toHaveProp(
    'accessibilityLabel',
    'Account, Ada, synced',
  );
  expect(screen.getAllByText('Ada, synced', { includeHiddenElements: true })).toHaveLength(2);
  expect(screen.getByText('Settings')).toHaveStyle({
    fontFamily: 'ProductSans',
    fontSize: 18,
    fontWeight: '800',
  });
  expect(screen.getByText('Close')).toHaveStyle({ fontFamily: 'ProductSans', fontWeight: '500' });
});

function menuModalStyle() {
  const modal = screen.container.queryAll((node) => typeof node.props['onShow'] === 'function')[0];
  const sheet = modal?.children[0];
  if (sheet === undefined || typeof sheet === 'string') throw new Error('Menu modal is missing');
  return StyleSheet.flatten(sheet.props['style'] as StyleProp<ViewStyle>);
}

it('pads the profile menu modal by the safe-area insets', async () => {
  await render(
    <AppNavigation
      {...labels}
      items={items}
      width={320}
      pathname="/"
      theme={theme}
      insets={{ top: 24, bottom: 48, left: 4, right: 6 }}
      onNavigate={jest.fn()}
      profile={{
        label: 'Account',
        initials: 'AB',
        menu: [{ id: 'settings', label: 'Settings', href: '/settings' }],
      }}
    />,
  );
  await fireEvent.press(screen.getByRole('button', { name: 'AB, Account' }), event());
  expect(menuModalStyle()).toMatchObject({
    paddingTop: 32,
    paddingBottom: 56,
    paddingLeft: 12,
    paddingRight: 14,
  });
});

it('keeps the default menu modal padding without insets', async () => {
  await render(
    <SectionPicker
      closeLabel="Close"
      item={section}
      pathname="/progress/history"
      theme={theme}
      onNavigate={jest.fn()}
    />,
  );
  await fireEvent.press(screen.getByRole('button', { name: 'Progress, History' }), event());
  expect(menuModalStyle()).toMatchObject({
    paddingTop: 8,
    paddingBottom: 8,
    paddingLeft: 8,
    paddingRight: 8,
  });
});

it('pads the section picker modal by the safe-area insets', async () => {
  await render(
    <SectionPicker
      closeLabel="Close"
      item={section}
      pathname="/progress/history"
      theme={theme}
      insets={{ bottom: 30 }}
      onNavigate={jest.fn()}
    />,
  );
  await fireEvent.press(screen.getByRole('button', { name: 'Progress, History' }), event());
  expect(menuModalStyle()).toMatchObject({ paddingTop: 8, paddingBottom: 38 });
});

it('uses activeFontFamily for the selected menu entry only', async () => {
  const themed: NavigationTheme = {
    ...theme,
    typography: { fontFamily: 'Plex_400Regular', activeFontFamily: 'Plex_600SemiBold' },
  };
  await render(
    <AppNavigation
      {...labels}
      items={items}
      width={1024}
      pathname="/settings"
      theme={themed}
      onNavigate={jest.fn()}
      profile={{
        label: 'Account',
        initials: 'AD',
        menu: [
          { id: 'settings', label: 'Settings', href: '/settings' },
          { id: 'help', label: 'Help', href: '/help' },
        ],
      }}
    />,
  );
  await fireEvent.press(screen.getByRole('button', { name: 'AD, Account' }), event());
  expect(screen.getByText('Settings')).toHaveStyle({ fontFamily: 'Plex_600SemiBold' });
  expect(screen.getByText('Help')).toHaveStyle({ fontFamily: 'Plex_400Regular' });
  expect(screen.getByText('Close')).toHaveStyle({ fontFamily: 'Plex_400Regular' });
});

type FontWeight = NavigationTypography['fontWeight'];
it.each<{ typography: NavigationTypography; selected: FontWeight; other: FontWeight }>([
  { typography: { fontFamily: 'Plex' }, selected: '400', other: '400' },
  { typography: { activeFontFamily: 'Plex_600SemiBold' }, selected: '400', other: '400' },
  { typography: { fontFamily: 'Plex', fontWeight: '500' }, selected: '500', other: '500' },
  { typography: { fontFamily: 'Plex', activeFontWeight: '700' }, selected: '700', other: '400' },
  { typography: { fontSize: 18 }, selected: '700', other: '400' },
])(
  'gives the open entry a bold weight only by request or in the system font: $typography',
  async ({ typography, selected, other }) => {
    await render(
      <AppNavigation
        {...labels}
        items={items}
        width={1024}
        pathname="/"
        theme={{ ...theme, typography }}
        onNavigate={jest.fn()}
      />,
    );
    expect(screen.getByText('Home')).toHaveStyle({ fontWeight: selected });
    expect(screen.getByText('Progress')).toHaveStyle({ fontWeight: other });
  },
);

it('uses product typography for compact labels and section pickers', async () => {
  const themed: NavigationTheme = {
    ...theme,
    typography: { fontFamily: 'ProductSans', barFontSize: 12, fontSize: 17 },
  };
  await render(
    <AppNavigation
      {...labels}
      items={items}
      width={320}
      pathname="/"
      theme={themed}
      onNavigate={jest.fn()}
    />,
  );
  expect(screen.getByText('Home')).toHaveStyle({ fontFamily: 'ProductSans', fontSize: 12 });
  await render(
    <SectionPicker
      closeLabel="Close"
      item={section}
      pathname="/progress"
      theme={themed}
      onNavigate={jest.fn()}
    />,
  );
  expect(screen.getByText('Overview')).toHaveStyle({ fontFamily: 'ProductSans', fontSize: 17 });
});

it('names the initials only while the avatar shows them', async () => {
  const { container } = await render(
    <AppNavigation
      {...labels}
      items={items}
      pathname="/"
      theme={theme}
      onNavigate={jest.fn()}
      profile={{ ...profile, imageUrl: '/avatar.png' }}
    />,
  );
  expect(screen.getByRole('link', { name: 'Account' })).toBeOnTheScreen();
  const [image] = container.queryAll((node) => node.type === 'Image');
  if (image === undefined) throw new Error('The avatar has no image.');
  await fireEvent(image, 'error');
  expect(screen.getByRole('link', { name: 'AB, Account' })).toBeOnTheScreen();
});

it.each([
  { width: 320, collapsed: false },
  { width: 1024, collapsed: false },
  { width: 1024, collapsed: true },
])(
  'renders a custom profile avatar at $width px, collapsed=$collapsed',
  async ({ width, collapsed }) => {
    const renderAvatar = jest.fn(({ active, size }: { active: boolean; size: number }) => (
      <Text accessibilityRole="image" accessibilityLabel="Product glyph" testID="profile-glyph">
        {active ? 'Selected glyph' : 'Glyph'} at {size}
      </Text>
    ));
    const { rerender } = await render(
      <AppNavigation
        {...labels}
        items={items}
        width={width}
        pathname="/settings"
        collapsed={collapsed}
        theme={theme}
        onNavigate={jest.fn()}
        profile={{
          label: 'Account',
          subtitle: 'Ada, synced',
          initials: 'AD',
          imageUrl: '/avatar.png',
          renderAvatar,
          menu: [{ id: 'settings', label: 'Settings', href: '/settings' }],
        }}
      />,
    );
    const button = screen.getByRole('button', { name: 'Account, Ada, synced' });
    expect(
      within(button).getByTestId('profile-glyph', { includeHiddenElements: true }),
    ).toHaveTextContent('Selected glyph at 28');
    expect(screen.queryByRole('image', { name: 'Product glyph' })).toBeNull();
    expect(screen.queryByText('AD', { includeHiddenElements: true })).toBeNull();
    expect(renderAvatar).toHaveBeenCalledWith({ active: true, size: 28 });
    await fireEvent(button, 'focus', event());
    expect(button).toHaveStyle({ borderColor: theme.activeText });
    await fireEvent.press(button, event());
    expect(screen.getByTestId('navigation-menu')).toHaveProp(
      'accessibilityLabel',
      'Account, Ada, synced',
    );
    expect(
      within(screen.getByTestId('navigation-menu')).getByText('Ada, synced', {
        includeHiddenElements: true,
      }),
    ).toHaveTextContent('Ada, synced');
    await fireEvent.press(screen.getByRole('button', { name: 'Close' }), event());
    expect(screen.getByRole('button', { name: 'Account, Ada, synced' })).toBeOnTheScreen();
    await rerender(
      <AppNavigation
        {...labels}
        items={items}
        width={width}
        pathname="/"
        collapsed={collapsed}
        theme={theme}
        onNavigate={jest.fn()}
        profile={{ label: 'Account', initials: 'AD', renderAvatar, href: '/profile' }}
      />,
    );
    expect(screen.getByRole('link', { name: 'Account' })).toBeOnTheScreen();
    expect(renderAvatar).toHaveBeenLastCalledWith({ active: false, size: 28 });
  },
);

it.each([
  { width: 320, collapsed: false },
  { width: 1024, collapsed: false },
  { width: 1024, collapsed: true },
])(
  'keeps the initials in a visible circle on the open profile at $width px, collapsed=$collapsed',
  async ({ width, collapsed }) => {
    const navigation = (pathname: string) => (
      <AppNavigation
        {...labels}
        items={items}
        profile={profile}
        width={width}
        collapsed={collapsed}
        pathname={pathname}
        theme={theme}
        onNavigate={jest.fn()}
      />
    );
    const circle = () => screen.getByText('AB', { includeHiddenElements: true }).parent;
    const { rerender } = await render(navigation('/profile'));
    expect(screen.getByRole('link', { name: 'AB, Account' })).toHaveStyle({
      backgroundColor: theme.activeBackground,
    });
    expect(circle()).toHaveStyle({ backgroundColor: theme.background });
    await rerender(navigation('/'));
    expect(screen.getByRole('link', { name: 'AB, Account' })).toHaveStyle({
      backgroundColor: theme.background,
    });
    expect(circle()).toHaveStyle({ backgroundColor: theme.activeBackground });
  },
);

function ReservedHeight({
  theme,
  slotHeight = 0,
}: {
  readonly theme?: NavigationTheme;
  readonly slotHeight?: number;
}) {
  return <Text testID="reserved-height">{useNavigationBarHeight(24, theme, slotHeight)}</Text>;
}

it.each([1, 1.3, 2])('reserves compact navigation space at font scale %s', async (fontScale) => {
  jest
    .spyOn(nativeModules, 'useWindowDimensions')
    .mockReturnValue({ width: 600, height: 800, scale: 1, fontScale });
  await render(
    <>
      <ReservedHeight />
      <AppNavigation
        {...labels}
        items={items}
        pathname="/"
        theme={theme}
        onNavigate={jest.fn()}
        insets={{ bottom: 24 }}
        profile={{ label: 'Account', initials: 'AB', href: '/profile' }}
      />
    </>,
  );
  const height = getNavigationBarHeight(fontScale, 24);
  expect(screen.getByTestId('primary-navigation')).toHaveStyle({ minHeight: height });
  expect(screen.getByTestId('reserved-height').props['children']).toBe(height);
  expect(screen.getByText('Home')).toHaveStyle({ lineHeight: 16 });
  expect(screen.getByText('AB', { includeHiddenElements: true })).toHaveProp(
    'allowFontScaling',
    false,
  );
  expect(screen.getByText('filled', { includeHiddenElements: true }).parent).toHaveStyle({
    height: Math.max(28, 24 * fontScale),
    justifyContent: 'center',
  });
  expect(screen.getByText('AB', { includeHiddenElements: true }).parent?.parent).toHaveStyle({
    height: Math.max(28, 24 * fontScale),
    justifyContent: 'center',
  });
  jest.restoreAllMocks();
});

it.each([
  { os: 'android', fontScale: 1, lineHeight: 17, includeFontPadding: undefined },
  { os: 'android', fontScale: 1.3, lineHeight: undefined, includeFontPadding: false },
  { os: 'android', fontScale: 2, lineHeight: undefined, includeFontPadding: false },
  { os: 'ios', fontScale: 2, lineHeight: 17, includeFontPadding: undefined },
] as const)(
  'gives labels on $os at font scale $fontScale the line height $lineHeight',
  async ({ os, fontScale, lineHeight, includeFontPadding }) => {
    jest.replaceProperty(Platform, 'OS', os);
    jest.spyOn(nativeModules.PixelRatio, 'getFontScale').mockReturnValue(fontScale);
    const typography = { fontFamily: 'ProductSans', barFontSize: 11.5, lineHeight: 17 };
    const navigation = (width: number) => (
      <AppNavigation
        {...labels}
        items={items}
        width={width}
        pathname="/"
        theme={{ ...theme, typography }}
        onNavigate={jest.fn()}
        profile={{ label: 'Account', subtitle: 'Ada, synced', initials: 'AD', href: '/profile' }}
      />
    );
    const { rerender } = await render(navigation(600));
    expect(screen.getByText('Home')).toHaveStyle({ fontSize: 11.5, lineHeight: 17 });
    await rerender(navigation(1024));
    for (const label of ['Home', 'Ada, synced']) {
      expect(screen.getByText(label)).toHaveStyle({ lineHeight, includeFontPadding });
    }
  },
);

it.each([600, 1024])(
  'enters a visible parent when its active child is hidden at width %s',
  async (width) => {
    await render(
      <AppNavigation
        {...labels}
        items={items}
        width={width}
        defaultCollapsed
        pathname="/progress/history?range=4w"
        theme={theme}
        onNavigate={jest.fn()}
      />,
    );
    expect(screen.getByRole(width === 1024 ? 'button' : 'link', { name: 'Progress' })).toHaveProp(
      'tabIndex',
      0,
    );
    expect(screen.getByRole('link', { name: 'Home' })).toHaveProp('tabIndex', -1);
  },
);

it('uses the same custom typography and spacing in the bar and height hook', async () => {
  jest.spyOn(nativeModules, 'useWindowDimensions').mockReturnValue({
    width: 600,
    height: 800,
    scale: 1,
    fontScale: 1.3,
  });
  const customTheme = { ...theme, spacing: 12, typography: { barFontSize: 18, lineHeight: 30 } };
  await render(
    <>
      <ReservedHeight theme={customTheme} />
      <AppNavigation
        {...labels}
        items={items}
        profile={profile}
        pathname="/"
        theme={customTheme}
        onNavigate={jest.fn()}
        insets={{ bottom: 24 }}
      />
    </>,
  );
  expect(screen.getByTestId('primary-navigation')).toHaveStyle({
    minHeight: 129.2,
    borderTopWidth: 1,
  });
  expect(screen.getByTestId('reserved-height').props['children']).toBe(129.2);
  expect(screen.getByRole('link', { name: 'AB, Account' })).toHaveStyle({
    padding: 8,
    borderWidth: 3,
    gap: 12,
  });
  expect(screen.getByText('Account')).toHaveStyle({ fontSize: 18, lineHeight: 30 });
  jest.restoreAllMocks();
});

it.each(['android', 'ios'] as const)(
  'runs profile navigation and actions after %s dismissal',
  async (platform) => {
    jest.replaceProperty(Platform, 'OS', platform);
    let dismiss: (() => void) | undefined;
    const OriginalModal = nativeModules.Modal;
    class ObservedModal extends OriginalModal {
      override render() {
        dismiss = this.props.onDismiss;
        return super.render();
      }
    }
    jest.spyOn(nativeModules, 'Modal', 'get').mockReturnValue(ObservedModal);
    const frames: FrameRequestCallback[] = [];
    jest.spyOn(globalThis, 'requestAnimationFrame').mockImplementation((callback) => {
      frames.push(callback);
      return frames.length;
    });
    jest.spyOn(globalThis, 'cancelAnimationFrame').mockImplementation(() => undefined);
    const navigate = jest.fn(() => {
      expect(screen.queryByRole('menu')).toBeNull();
    });
    const action = jest.fn(() => {
      expect(screen.queryByRole('menu')).toBeNull();
    });
    await render(
      <AppNavigation
        {...labels}
        items={items}
        pathname="/"
        theme={theme}
        onNavigate={navigate}
        profile={{
          label: 'Account',
          initials: 'AB',
          menu: [
            { id: 'settings', label: 'Settings', href: '/settings' },
            { id: 'signout', label: 'Sign out', onSelect: action },
          ],
        }}
      />,
    );
    for (const name of ['Settings', 'Sign out']) {
      await fireEvent.press(screen.getByRole('button', { name: 'AB, Account' }), event());
      await fireEvent.press(screen.getByRole('menuitem', { name }), event());
      expect(navigate).toHaveBeenCalledTimes(name === 'Settings' ? 0 : 1);
      expect(action).not.toHaveBeenCalled();
      expect(screen.queryByRole('menu')).toBeNull();
      if (platform === 'ios') {
        expect(dismiss).toBeDefined();
        await act(() => {
          dismiss?.();
        });
        await act(() => {
          dismiss?.();
        });
      } else {
        expect(frames).toHaveLength(name === 'Settings' ? 1 : 2);
        await act(() => {
          frames.at(-1)?.(0);
        });
        await act(() => {
          frames.at(-1)?.(0);
        });
      }
    }
    expect(navigate).toHaveBeenCalledTimes(1);
    expect(navigate).toHaveBeenCalledWith('/settings');
    expect(action).toHaveBeenCalledTimes(1);
    jest.restoreAllMocks();
  },
);

it('cancels a queued selection when navigation unmounts', async () => {
  jest.replaceProperty(Platform, 'OS', 'android');
  let frame: FrameRequestCallback | undefined;
  jest.spyOn(globalThis, 'requestAnimationFrame').mockImplementation((callback) => {
    frame = callback;
    return 42;
  });
  const cancel = jest.spyOn(globalThis, 'cancelAnimationFrame').mockImplementation(() => undefined);
  const navigate = jest.fn();
  const view = await render(
    <SectionPicker
      closeLabel="Close"
      item={section}
      pathname="/progress"
      theme={theme}
      onNavigate={navigate}
    />,
  );
  await fireEvent.press(screen.getByRole('button', { name: 'Progress, Overview' }), event());
  await fireEvent.press(screen.getByRole('menuitem', { name: 'History' }), event());
  expect(navigate).not.toHaveBeenCalled();
  await view.unmount();
  expect(cancel).toHaveBeenCalledWith(42);
  await act(() => {
    frame?.(0);
  });
  expect(navigate).not.toHaveBeenCalled();
  jest.restoreAllMocks();
});

it.each([false, true])(
  'renders danger menu text on the background, selected=%s',
  async (selected) => {
    await render(
      <AppNavigation
        {...labels}
        items={items}
        theme={theme}
        pathname={selected ? '/delete' : '/'}
        onNavigate={jest.fn()}
        profile={{
          label: 'Account',
          initials: 'AB',
          menu: [{ id: 'delete', label: 'Delete account', tone: 'danger', href: '/delete' }],
        }}
      />,
    );
    await fireEvent.press(screen.getByRole('button', { name: 'AB, Account' }), event());
    const entry = screen.getByRole('menuitem', { name: 'Delete account' });
    expect(entry).toHaveStyle({ backgroundColor: theme.background });
    expect(within(entry).getByText('Delete account')).toHaveStyle({ color: theme.danger });
    expect(entry).toHaveProp('accessibilityState', { disabled: false, selected });
  },
);

it.each(
  [1, 2].flatMap((fontScale) => [
    { width: 320, collapsed: false, fontScale },
    { width: 1024, collapsed: false, fontScale },
    { width: 1024, collapsed: true, fontScale },
  ]),
)(
  'renders brand and accessory at $width, collapsed=$collapsed, font scale $fontScale',
  async ({ width, collapsed, fontScale }) => {
    jest
      .spyOn(nativeModules, 'useWindowDimensions')
      .mockReturnValue({ width, height: 900, scale: 1, fontScale });
    const renderBrand = jest.fn(({ collapsed: small }: { collapsed: boolean }) => (
      <Text>{small ? 'B' : 'Baukit'}</Text>
    ));
    const renderAccessory = jest.fn(() => <Text accessibilityRole="text">Workout active</Text>);
    const changed = jest.fn();
    await render(
      <AppNavigation
        {...labels}
        width={width}
        collapsed={collapsed}
        items={items}
        pathname="/"
        theme={theme}
        onNavigate={jest.fn()}
        renderBrand={renderBrand}
        renderAccessory={renderAccessory}
        onBarHeightChange={changed}
      />,
    );
    const layout = width === 320 ? 'bar' : 'rail';
    expect(renderBrand).toHaveBeenCalledWith({ layout, collapsed });
    expect(renderAccessory).toHaveBeenCalledWith({ layout, collapsed });
    expect(screen.getByText(collapsed ? 'B' : 'Baukit')).toBeOnTheScreen();
    expect(screen.getByText('Workout active')).toBeOnTheScreen();
    if (layout === 'bar') {
      expect(screen.getByTestId('navigation-items')).toHaveStyle({
        height: getNavigationBarHeight(fontScale) - 1,
      });
      await fireEvent(screen.getByTestId('navigation-slots'), 'layout', {
        nativeEvent: { layout: { x: 0, y: 0, width: 320, height: 52 } },
      });
      expect(screen.getByTestId('primary-navigation')).toHaveStyle({
        minHeight: getNavigationBarHeight(fontScale, 0, { slotHeight: 52 }),
      });
      expect(changed).toHaveBeenLastCalledWith(
        getNavigationBarHeight(fontScale, 0, { slotHeight: 52 }),
      );
    } else expect(changed).not.toHaveBeenCalled();
  },
);

it('drops a queued action if the menu reopens before the dismissal frame', async () => {
  jest.replaceProperty(Platform, 'OS', 'android');
  const frames: FrameRequestCallback[] = [];
  jest.spyOn(globalThis, 'requestAnimationFrame').mockImplementation((callback) => {
    frames.push(callback);
    return frames.length;
  });
  const cancel = jest.spyOn(globalThis, 'cancelAnimationFrame').mockImplementation(() => undefined);
  const action = jest.fn();
  await render(
    <AppNavigation
      {...labels}
      items={items}
      theme={theme}
      pathname="/"
      onNavigate={jest.fn()}
      profile={{
        label: 'Account',
        initials: 'AB',
        menu: [{ id: 'signout', label: 'Sign out', onSelect: action }],
      }}
    />,
  );
  await fireEvent.press(screen.getByRole('button', { name: 'AB, Account' }), event());
  await fireEvent.press(screen.getByRole('menuitem', { name: 'Sign out' }), event());
  await fireEvent.press(screen.getByRole('button', { name: 'AB, Account' }), event());
  expect(cancel).toHaveBeenCalledWith(1);
  await act(() => {
    frames[0]?.(0);
  });
  expect(action).not.toHaveBeenCalled();
  await fireEvent.press(screen.getByRole('menuitem', { name: 'Sign out' }), event());
  await act(() => {
    frames[1]?.(0);
  });
  expect(action).toHaveBeenCalledTimes(1);
});

it('reserves measured slot height through the native height hook at 200%', async () => {
  jest
    .spyOn(nativeModules, 'useWindowDimensions')
    .mockReturnValue({ width: 320, height: 900, scale: 1, fontScale: 2 });
  await render(<ReservedHeight slotHeight={64} />);
  expect(screen.getByTestId('reserved-height').props['children']).toBe(
    getNavigationBarHeight(2, 24, { slotHeight: 64 }),
  );
});

it('removes slot height when conditional content disappears', async () => {
  jest
    .spyOn(nativeModules, 'useWindowDimensions')
    .mockReturnValue({ width: 320, height: 900, scale: 1, fontScale: 1 });
  const props = {
    ...labels,
    items,
    theme,
    pathname: '/',
    onNavigate: jest.fn(),
    onBarHeightChange: jest.fn(),
  };
  await render(<AppNavigation {...props} renderBrand={() => <Text>Baukit</Text>} />);
  await fireEvent(screen.getByTestId('navigation-slots'), 'layout', {
    nativeEvent: { layout: { x: 0, y: 0, width: 320, height: 52 } },
  });
  expect(props.onBarHeightChange).toHaveBeenLastCalledWith(
    getNavigationBarHeight(1, 0, { slotHeight: 52 }),
  );
  await screen.rerender(
    <AppNavigation {...props} renderBrand={() => null} renderAccessory={() => false} />,
  );
  expect(screen.queryByTestId('navigation-slots')).toBeNull();
  expect(screen.getByTestId('primary-navigation')).toHaveStyle({
    minHeight: getNavigationBarHeight(),
  });
  expect(props.onBarHeightChange).toHaveBeenLastCalledWith(getNavigationBarHeight());
});
