import type { ReactElement } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { useAsyncAction } from '@baukit/async/react';
import { useTranslation } from 'react-i18next';

import { useTheme, type AppTheme } from '../theme';

const TOUCH_TARGET = 44;
const SWATCH_SIZE = 16;

export interface Choice<T extends string> {
  readonly value: T;
  readonly label: string;
  /** Shown as a colored dot before the label. */
  readonly color?: string;
}

/** A list of choices that saves on press and says so when saving fails. */
export function ChoiceGroup<T extends string>({
  label,
  choices,
  selected,
  onSelect,
}: {
  readonly label: string;
  readonly choices: readonly Choice<T>[];
  readonly selected: string;
  readonly onSelect: (value: T) => Promise<void>;
}): ReactElement {
  const { t } = useTranslation('settings');
  const { theme } = useTheme();
  const styles = createStyles(theme);
  const saving = useAsyncAction(onSelect);

  return (
    <View style={styles.field}>
      <Text style={styles.label}>{label}</Text>
      <View
        accessibilityHint={t('choiceHint')}
        accessibilityLabel={label}
        accessibilityRole="radiogroup"
        style={styles.choices}
      >
        {choices.map((choice) => {
          const checked = choice.value === selected;
          const accessibilityState = { checked };
          return (
            <Pressable
              accessibilityRole="radio"
              accessibilityState={accessibilityState}
              key={choice.value}
              onPress={() => {
                saving.run(choice.value);
              }}
              style={[styles.choice, checked ? styles.choiceChecked : undefined]}
            >
              {choice.color === undefined ? null : (
                <View style={[styles.swatch, { backgroundColor: choice.color }]} />
              )}
              <Text style={[styles.choiceText, checked ? styles.choiceTextChecked : undefined]}>
                {choice.label}
              </Text>
            </Pressable>
          );
        })}
      </View>
      {saving.state.status === 'failed' ? (
        <Text accessibilityLiveRegion="assertive" style={styles.error}>
          {t('saveFailed')}
        </Text>
      ) : null}
    </View>
  );
}

function createStyles(theme: AppTheme) {
  return StyleSheet.create({
    field: { gap: theme.space.small },
    label: { color: theme.color.text, fontSize: 16, fontWeight: '600' },
    choices: { flexDirection: 'row', flexWrap: 'wrap', gap: theme.space.small },
    choice: {
      alignItems: 'center',
      borderColor: theme.color.border,
      borderRadius: theme.radius.button,
      borderWidth: 2,
      flexDirection: 'row',
      gap: theme.space.small,
      minHeight: TOUCH_TARGET,
      minWidth: TOUCH_TARGET,
      paddingHorizontal: theme.space.medium,
      paddingVertical: theme.space.small,
    },
    choiceChecked: { borderColor: theme.color.accentControl },
    choiceText: { color: theme.color.text },
    choiceTextChecked: { color: theme.color.accentText, fontWeight: '700' },
    swatch: {
      borderColor: theme.color.border,
      borderRadius: SWATCH_SIZE / 2,
      borderWidth: 1,
      height: SWATCH_SIZE,
      width: SWATCH_SIZE,
    },
    error: { color: theme.color.error },
  });
}
