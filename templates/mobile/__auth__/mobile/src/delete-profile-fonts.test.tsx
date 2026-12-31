import { render, screen } from '@testing-library/react-native';

import { DeleteProfileScreen } from './delete-profile-screen';
import { initializeI18n } from './localization/i18n';
import { defaultAppearance } from './settings/appearance';
import { textsWithoutFont } from './test/text-fonts';
import { AppThemeProvider } from './theme';

jest.mock('./text-faces', () => ({
  textFaces:
    jest.requireActual<typeof import('./test/text-fonts')>('./test/text-fonts').TEST_TEXT_FACES,
}));
jest.mock('@baukit/a11y-core', () => ({
  announce: jest.fn(),
  focusAccessibilityElement: jest.fn(),
}));
jest.mock('expo-localization', () => ({
  getLocales: () => [{ languageTag: 'en' }],
}));

it('applies textFaces to every text on the delete profile page', async () => {
  await initializeI18n('en');
  await render(
    <AppThemeProvider appearance={defaultAppearance} persistAppearance={() => Promise.resolve()}>
      <DeleteProfileScreen
        erase={() =>
          Promise.resolve({
            status: 'erased',
            receipt: { status: 'completed', operationId: 'op-1' },
            warnings: [],
          })
        }
        available
      />
    </AppThemeProvider>,
  );
  expect(textsWithoutFont(screen.toJSON())).toEqual([]);
});
