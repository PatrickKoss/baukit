import { useRef, type ReactElement } from 'react';
import { Platform, Pressable, StyleSheet, Text, View } from 'react-native';
import { useRovingRadioGroup, type RovingKeyEvent } from '@baukit/a11y-core';
import { useAsyncAction } from '@baukit/async/react';
import { useTranslation } from 'react-i18next';

import { useSpokenHint } from '../spoken-hint';
import { useTheme, type AppTheme } from '../theme';
import { TOUCH_TARGET } from '../touch-target';

const SWATCH_SIZE = 16;

export interface Choice<T extends string> {
  readonly value: T;
  readonly label: string;
  /** Shown as a colored dot before the label. */
  readonly color?: string;
}

/** Saves the last choice. A choice made during a save is saved right after it. */
function useSavedChoice<T extends string>(onSelect: (value: T) => Promise<void>) {
  const last = useRef<T | null>(null);
  const saving = useAsyncAction(async () => {
    let saved: T | null = null;
    while (last.current !== null && last.current !== saved) {
      saved = last.current;
      await onSelect(saved);
    }
  });
  const choose = (value: T): void => {
    last.current = value;
    saving.run();
  };
  return { choose, failed: saving.state.status === 'failed' };
}

/** The arrow keys, Home, End and Space of a radio group. Android and iOS move between the choices themselves. */
function useWebRadioKeys<T extends string>(
  choices: readonly Choice<T>[],
  selected: string,
  choose: (value: T) => void,
) {
  const { radioProps } = useRovingRadioGroup<string>({
    options: choices.map(({ value }) => value),
    value: selected,
    onChange: (next) => {
      const choice = choices.find(({ value }) => value === next);
      if (choice !== undefined) choose(choice.value);
    },
  });
  return (index: number, value: T) => {
    if (Platform.OS !== 'web') return {};
    const roving = radioProps(index);
    return {
      ...roving,
      onKeyDown: (event: RovingKeyEvent) => {
        if (event.nativeEvent.key === ' ') {
          event.preventDefault();
          choose(value);
        } else roving.onKeyDown(event);
      },
    };
  };
}

/** A labelled list of which one choice is marked. */
export function RadioField<T extends string>({
  label,
  choices,
  selected,
  onChoose,
  hint,
  error,
}: {
  readonly label: string;
  readonly choices: readonly Choice<T>[];
  readonly selected: string;
  readonly onChoose: (value: T) => void;
  readonly hint: string;
  readonly error: string | undefined;
}): ReactElement {
  const { theme } = useTheme();
  const styles = createStyles(theme);
  const keyProps = useWebRadioKeys(choices, selected, onChoose);
  const { described, hintText } = useSpokenHint(hint);

  return (
    <View style={styles.field}>
      <Text style={styles.label}>{label}</Text>
      {hintText}
      <View
        {...described}
        accessibilityHint={hint}
        accessibilityLabel={label}
        accessibilityRole="radiogroup"
        style={styles.choices}
      >
        {choices.map((choice, index) => {
          const checked = choice.value === selected;
          return (
            <Pressable
              accessibilityRole="radio"
              aria-checked={checked}
              key={choice.value}
              {...keyProps(index, choice.value)}
              onPress={() => {
                onChoose(choice.value);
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
      {error === undefined ? null : (
        <Text accessibilityLiveRegion="assertive" style={styles.error}>
          {error}
        </Text>
      )}
    </View>
  );
}

/** A list of choices that saves on press and says so when saving fails. */
export function ChoiceGroup<T extends string>({
  onSelect,
  ...field
}: {
  readonly label: string;
  readonly choices: readonly Choice<T>[];
  readonly selected: string;
  readonly onSelect: (value: T) => Promise<void>;
}): ReactElement {
  const { t } = useTranslation('settings');
  const { choose, failed } = useSavedChoice(onSelect);
  return (
    <RadioField
      {...field}
      error={failed ? t('saveFailed') : undefined}
      hint={t('choiceHint')}
      onChoose={choose}
    />
  );
}

function createStyles(theme: AppTheme) {
  return StyleSheet.create({
    field: { gap: theme.space.small },
    label: { ...theme.font.semibold, color: theme.color.text, fontSize: 16 },
    choices: { flexDirection: 'row', flexWrap: 'wrap', gap: theme.space.small },
    choice: {
      alignItems: 'center',
      borderColor: theme.color.muted,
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
    choiceText: { ...theme.font.regular, color: theme.color.text },
    choiceTextChecked: { ...theme.font.bold, color: theme.color.accentText },
    swatch: {
      borderColor: theme.color.border,
      borderRadius: SWATCH_SIZE / 2,
      borderWidth: 1,
      height: SWATCH_SIZE,
      width: SWATCH_SIZE,
    },
    error: { ...theme.font.regular, color: theme.color.error },
  });
}
