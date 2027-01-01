{% raw %}import { act, fireEvent, render, screen } from '@testing-library/react-native';
import { Platform } from 'react-native';
import { usePathname } from 'expo-router';
import type { SectionTabs } from '@baukit/navigation/expo-router';
import * as navigation from '@baukit/navigation/native';
import { NavigationBar, WorkspacePicker } from './navigation-shell';
import { createTheme } from './theme';
import { initializeI18n } from './localization/i18n';
import { blendColors } from '@baukit/ui-tokens';

const lightTheme = createTheme('light');

const mockNavigate = jest.fn();
const mockReplace = jest.fn();
jest.mock('expo-router', () => ({
  usePathname: jest.fn(),
  useRouter: () => ({ navigate: mockNavigate, replace: mockReplace }),
}));
jest.mock('react-native-safe-area-context', () => ({
  useSafeAreaInsets: () => ({ top: 0, bottom: 12, left: 0, right: 0 }),
}));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});
const openTab = jest.fn();
const tabs: SectionTabs = {
  navigation: {
    emit: jest.fn(() => ({ defaultPrevented: false })),
    navigate: openTab,
  },
  state: {
    index: 1,
    routes: [
      { key: 'index-1', name: 'index' },
      { key: 'workspace-2', name: 'workspace' },
    ],
  },
};
beforeEach(async () => {
  await initializeI18n('en');
  jest.mocked(usePathname).mockReturnValue('/workspace/items');
});
afterEach(() => {
  jest.restoreAllMocks();
});
it('rotates the current compact section and keeps the profile last', async () => {
  await render(
    <NavigationBar tabs={tabs} profile={{ label: 'Profile', initials: 'A', href: '/' }} />,
  );
  expect(screen.getByText('☷', { includeHiddenElements: true })).toHaveStyle({
    color: lightTheme.color.accentText,
  });
  expect(screen.getByText('⌂', { includeHiddenElements: true })).toHaveStyle({
    color: lightTheme.color.text,
  });
  expect(screen.getByRole('link', { name: 'Workspace' })).toHaveStyle({
    backgroundColor: blendColors(lightTheme.color.accent, lightTheme.color.surface, 0.14),
  });
  await fireEvent.press(screen.getByRole('link', { name: 'Workspace' }), {
    nativeEvent: {},
    preventDefault: jest.fn(),
  });
  expect(mockNavigate).toHaveBeenCalledWith('/workspace/privacy');
  const links = screen.getAllByRole('link');
  expect(links.at(-1)).toBe(screen.getByRole('link', { name: 'A, Profile' }));
});
it('opens another compact section as the user left it', async () => {
  await render(<NavigationBar tabs={tabs} />);
  await fireEvent.press(screen.getByRole('link', { name: 'Today' }), {
    nativeEvent: {},
    preventDefault: jest.fn(),
  });
  expect(openTab).toHaveBeenCalledWith({ name: 'index', params: undefined, merge: true });
  expect(mockNavigate).not.toHaveBeenCalled();
});
it.each([false, true])(
  'applies section picker replacement=%s after closing on Android',
  async (shouldReplace) => {
    const Picker = navigation.SectionPicker;
    jest
      .spyOn(navigation, 'SectionPicker')
      .mockImplementation((props) => <Picker {...props} replace={shouldReplace} />);
    jest.replaceProperty(Platform, 'OS', 'android');
    const frames: FrameRequestCallback[] = [];
    jest.spyOn(globalThis, 'requestAnimationFrame').mockImplementation((callback) => {
      frames.push(callback);
      return frames.length;
    });
    jest.spyOn(globalThis, 'cancelAnimationFrame').mockImplementation(() => undefined);
    await render(<WorkspacePicker />);
    await fireEvent.press(screen.getByRole('button', { name: 'Workspace, Items' }));
    await fireEvent.press(screen.getByRole('menuitem', { name: 'Privacy' }), {
      nativeEvent: {},
      preventDefault: jest.fn(),
    });
    expect(mockNavigate).not.toHaveBeenCalled();
    expect(mockReplace).not.toHaveBeenCalled();
    expect(screen.queryByRole('menu')).toBeNull();
    expect(frames).toHaveLength(1);
    await act(() => {
      frames.forEach((frame) => {
        frame(0);
      });
    });
    if (shouldReplace) {
      expect(mockReplace).toHaveBeenCalledWith('/workspace/privacy');
      expect(mockReplace).toHaveBeenCalledTimes(1);
      expect(mockNavigate).not.toHaveBeenCalled();
    } else {
      expect(mockNavigate).toHaveBeenCalledWith('/workspace/privacy');
      expect(mockNavigate).toHaveBeenCalledTimes(1);
      expect(mockReplace).not.toHaveBeenCalled();
    }
  },
);
it('renders German navigation and menu controls from the catalog', async () => {
  await initializeI18n('de');
  await render(
    <>
      <NavigationBar tabs={tabs} />
      <WorkspacePicker />
    </>,
  );
  expect(screen.getByTestId('primary-navigation')).toHaveProp(
    'accessibilityLabel',
    'Hauptnavigation',
  );
  expect(screen.getByRole('link', { name: 'Heute' })).toBeOnTheScreen();
  await fireEvent.press(screen.getByRole('button', { name: 'Arbeitsbereich, Einträge' }));
  expect(screen.getByRole('menuitem', { name: 'Datenschutz' })).toBeOnTheScreen();
  expect(screen.getByRole('button', { name: 'Menü schließen' })).toBeOnTheScreen();
});
it('uses the semantic danger token for destructive profile actions', async () => {
  await render(
    <NavigationBar
      tabs={tabs}
      profile={{
        label: 'Account',
        initials: 'A',
        menu: [{ id: 'signout', label: 'Sign out', tone: 'danger', onSelect: jest.fn() }],
      }}
    />,
  );
  await fireEvent.press(screen.getByRole('button', { name: 'A, Account' }));
  expect(screen.getByText('Sign out')).toHaveStyle({ color: lightTheme.color.error });
});
{% endraw -%}
