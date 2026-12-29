import { createRef } from 'react';
import { StyleSheet, Text } from 'react-native';
import { render, screen } from '@testing-library/react-native';
import { SafeAreaInsetsContext } from 'react-native-safe-area-context';

import { initializeI18n } from '../localization/i18n';
import { createTheme } from '../theme';
import { PageDialog } from './page-dialog';

jest.mock('../theme', () => {
  const theme = jest.requireActual<typeof import('../theme')>('../theme');
  return { ...theme, useTheme: () => ({ theme: theme.createTheme('light') }) };
});

const INSETS = { top: 48, bottom: 24, left: 0, right: 0 };

it('scrolls between the system bars and colors the whole screen', async () => {
  await initializeI18n('en');
  await render(
    <SafeAreaInsetsContext.Provider value={INSETS}>
      <PageDialog
        failure={undefined}
        onClose={jest.fn()}
        onSubmit={jest.fn()}
        opener={createRef()}
        saving={false}
        submit="Save"
        title="Change"
      >
        <Text>Field</Text>
      </PageDialog>
    </SafeAreaInsetsContext.Provider>,
  );
  const backdrop = screen.getByTestId('dialog-backdrop');
  expect(backdrop).toHaveStyle({
    backgroundColor: createTheme('light').color.surface,
    flex: 1,
    paddingTop: INSETS.top,
    paddingBottom: INSETS.bottom,
  });
  const scroll = screen.getByTestId('dialog-scroll');
  const content = StyleSheet.flatten(scroll.props['contentContainerStyle'] as object);
  expect(content).toMatchObject({ padding: createTheme('light').space.medium });
});
