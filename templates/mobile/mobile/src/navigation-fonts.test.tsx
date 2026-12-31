{% raw %}import { render, screen, within } from '@testing-library/react-native';
import type { SectionTabs } from '@baukit/navigation/expo-router';

import { initializeI18n } from './localization/i18n';
import { NavigationBar, WorkspacePicker } from './navigation-shell';
import { TEST_TEXT_FACES, textsWithoutFont } from './test/text-fonts';

jest.mock('./text-faces', () => ({
  textFaces:
    jest.requireActual<typeof import('./test/text-fonts')>('./test/text-fonts').TEST_TEXT_FACES,
}));
jest.mock('expo-router', () => ({
  usePathname: () => '/workspace/items',
  useRouter: () => ({ navigate: jest.fn(), replace: jest.fn() }),
}));
jest.mock('react-native-safe-area-context', () => ({
  useSafeAreaInsets: () => ({ top: 0, bottom: 12, left: 0, right: 0 }),
}));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

const tabs: SectionTabs = {
  navigation: { emit: jest.fn(() => ({ defaultPrevented: false })), navigate: jest.fn() },
  state: {
    index: 1,
    routes: [
      { key: 'index-1', name: 'index' },
      { key: 'workspace-2', name: 'workspace' },
    ],
  },
};

it('applies textFaces to every label of the navigation', async () => {
  await initializeI18n('en');
  await render(
    <>
      <NavigationBar tabs={tabs} profile={{ label: 'Profile', initials: 'A', href: '/' }} />
      <WorkspacePicker />
    </>,
  );
  expect(textsWithoutFont(screen.toJSON())).toEqual([]);
  const open = within(screen.getByRole('link', { name: 'Workspace' }));
  expect(open.getByText('Workspace', { includeHiddenElements: true })).toHaveStyle(
    TEST_TEXT_FACES.bold,
  );
});
{% endraw -%}
