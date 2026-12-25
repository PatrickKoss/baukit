import { render } from '@testing-library/react-native';

import PrivacyScreen from '../app/(tabs)/workspace/privacy';
import { untranslated } from './test/untranslated';

jest.mock('./navigation-shell', () => ({ WorkspacePicker: () => null }));
jest.mock('./theme', () => {
  const theme = jest.requireActual<typeof import('./theme')>('./theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

it('translates the privacy page', async () => {
  expect(await untranslated(() => render(<PrivacyScreen />))).toEqual([]);
});
