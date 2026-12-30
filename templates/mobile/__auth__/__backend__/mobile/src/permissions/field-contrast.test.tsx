import { createRef } from 'react';
import { StyleSheet, type StyleProp, type TextInput, type ViewStyle } from 'react-native';
import { render, screen } from '@testing-library/react-native';
import { contrastRatio } from '@baukit/ui-tokens';

import { defaultAppearance } from '../settings/appearance';
import { RadioField } from '../settings/choice-group';
import { AppThemeProvider, createTheme } from '../theme';
import { TextField } from './form-fields';

const READABLE_CONTROL = 3;

it.each(['light', 'dark'] as const)(
  'draws an empty field and a free choice that stand out in the %s theme',
  async (mode) => {
    const appearance = { ...defaultAppearance, mode };
    await render(
      <AppThemeProvider appearance={appearance} persistAppearance={() => Promise.resolve()}>
        <TextField
          error={undefined}
          help="Help"
          inputRef={createRef<TextInput>()}
          label="Name"
          onChange={jest.fn()}
          value=""
        />
        <RadioField
          choices={[{ value: 'all', label: 'All' }]}
          error={undefined}
          hint="Hint"
          label="Reach"
          onChoose={jest.fn()}
          selected="only"
        />
      </AppThemeProvider>,
    );
    const { background } = createTheme(mode).color;
    for (const control of [screen.getByLabelText('Name'), screen.getByRole('radio')]) {
      const { style }: { style?: StyleProp<ViewStyle> } = control.props;
      const { borderColor } = StyleSheet.flatten(style);
      expect(contrastRatio(String(borderColor), background)).toBeGreaterThanOrEqual(
        READABLE_CONTROL,
      );
    }
  },
);
