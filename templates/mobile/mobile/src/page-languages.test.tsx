import { act, render } from '@testing-library/react-native';

import TodayScreen from '../app/(tabs)/index';
import { PRODUCT_NAME } from './product';
import { untranslated } from './test/untranslated';

jest.mock('./api', () => ({ listItems: jest.fn() }));
jest.mock('./app-shell', () => ({
  useAnalyticsConsent: () => ({ consent: 'unknown', setConsent: jest.fn() }),
}));
jest.mock('expo-router', () => ({ useFocusEffect: jest.fn() }));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

import { listItems } from './api';

const ITEM = { id: 'item-1', name: 'First item' };

async function renderHome() {
  const rendered = await render(<TodayScreen />);
  await act(() => new Promise((resolve) => setTimeout(resolve, 0)));
  return rendered;
}

it.each([
  ['shows items', () => Promise.resolve([ITEM])],
  ['has no items', () => Promise.resolve([])],
  ['loads', () => new Promise<never>(() => undefined)],
  ['could not load', () => Promise.reject(new Error('offline'))],
])('translates the home page when it %s', async (_when, answer) => {
  jest.mocked(listItems).mockReset().mockImplementation(answer);
  expect(await untranslated(renderHome, [PRODUCT_NAME, ITEM.id, ITEM.name])).toEqual([]);
});
