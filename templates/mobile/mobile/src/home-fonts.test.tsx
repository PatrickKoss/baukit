import { act, render, screen } from '@testing-library/react-native';

import TodayScreen from '../app/(tabs)/index';
import { initializeI18n } from './localization/i18n';
import { textsWithoutFont } from './test/text-fonts';

jest.mock('./text-faces', () => ({
  textFaces:
    jest.requireActual<typeof import('./test/text-fonts')>('./test/text-fonts').TEST_TEXT_FACES,
}));
jest.mock('./api', () => ({
  listItems: jest.fn(() => Promise.resolve([{ id: 'item-1', name: 'First item' }])),
}));
jest.mock('./app-shell', () => ({
  useAnalyticsConsent: () => ({ consent: 'unknown', setConsent: jest.fn() }),
}));
jest.mock('expo-router', () => ({ useFocusEffect: jest.fn() }));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

it('applies textFaces to every text on the start page', async () => {
  await initializeI18n('en');
  await render(<TodayScreen />);
  await act(() => new Promise((resolve) => setTimeout(resolve, 0)));
  expect(textsWithoutFont(screen.toJSON())).toEqual([]);
});
