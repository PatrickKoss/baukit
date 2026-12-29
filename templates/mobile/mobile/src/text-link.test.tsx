import { render, screen } from '@testing-library/react-native';

import { defaultAppearance } from './settings/appearance';
import { TextLink } from './text-link';
import { AppThemeProvider } from './theme';
import { TOUCH_TARGET } from './touch-target';

it.each([false, true])('is a link as high as a button (danger: %s)', async (danger) => {
  await render(
    <AppThemeProvider appearance={defaultAppearance} persistAppearance={jest.fn()}>
      <TextLink danger={danger} href="/settings" label="Settings" />
    </AppThemeProvider>,
  );
  expect(screen.getByRole('link', { name: 'Settings' })).toHaveStyle({
    justifyContent: 'center',
    minHeight: TOUCH_TARGET,
  });
});
