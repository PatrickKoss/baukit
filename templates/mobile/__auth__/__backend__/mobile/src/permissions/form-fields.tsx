import type { ReactElement, RefObject } from 'react';
import { Platform, Pressable, Text, TextInput, View } from 'react-native';
import { KeyboardGroup } from '@baukit/a11y-core/native';
import {
  addedRisks,
  groupPermissions,
  isClosedByChoice,
  usablePermissions,
  withPermission,
  type ObjectChoices,
  type Permission,
} from '@baukit/api-runtime/permissions';

import { RadioField } from '../settings/choice-group';
import { useSpokenHint } from '../spoken-hint';
import { Notice } from './notice';
import { useObjectTexts } from './object-texts';
import { usePermissionStyles } from './styles';
import { useTexts } from './texts';

export function TextField({
  label,
  help,
  value,
  onChange,
  error,
  inputMode,
  inputRef,
}: {
  readonly label: string;
  readonly help: string;
  readonly value: string;
  readonly onChange: (value: string) => void;
  readonly error: string | undefined;
  readonly inputMode?: 'numeric';
  readonly inputRef: RefObject<TextInput | null>;
}): ReactElement {
  const styles = usePermissionStyles();
  const hint = error ?? help;
  const { described, hintText } = useSpokenHint(hint);
  return (
    <KeyboardGroup style={styles.field}>
      <Text style={styles.label}>{label}</Text>
      <TextInput
        {...described}
        accessibilityHint={hint}
        accessibilityLabel={label}
        autoComplete="off"
        autoCorrect={false}
        inputMode={inputMode}
        onChangeText={onChange}
        ref={inputRef}
        style={[styles.input, error === undefined ? undefined : styles.invalid]}
        value={value}
      />
      {hintText}
      <Text style={styles.muted}>{help}</Text>
      <Notice text={error} tone="error" />
    </KeyboardGroup>
  );
}

const LIFETIMES = [7, 30, 90, 365] as const;
const KEEP = 'keep';

/** `days` is `undefined` for the expiry that `keep` describes. */
export function ExpiryField({
  days,
  keep,
  onChange,
  error,
}: {
  readonly days: number | undefined;
  readonly keep?: string;
  readonly onChange: (days: number | undefined) => void;
  readonly error: string | undefined;
}): ReactElement {
  const { t } = useTexts();
  const lifetimes = LIFETIMES.map((lifetime) => ({
    value: String(lifetime),
    label: t('form.days', { days: lifetime }),
  }));
  return (
    <RadioField
      choices={keep === undefined ? lifetimes : [{ value: KEEP, label: keep }, ...lifetimes]}
      error={error}
      hint={t('form.expiryHint')}
      label={t('form.expiry')}
      onChoose={(value) => {
        onChange(value === KEEP ? undefined : Number(value));
      }}
      selected={days === undefined ? KEEP : String(days)}
    />
  );
}

interface KeyPress {
  readonly key: string;
  readonly repeat: boolean;
  readonly preventDefault: () => void;
}

/** In a browser React Native presses a checkbox with Enter only, and Space scrolls the page. */
function webSpaceKey(press: () => void): object {
  if (Platform.OS !== 'web') return {};
  return {
    onKeyDown: (event: KeyPress) => {
      if (event.key !== ' ') return;
      event.preventDefault();
      if (!event.repeat) press();
    },
  };
}

export function CheckRow({
  label,
  note,
  checked,
  disabled = false,
  onChange,
  rowRef,
}: {
  readonly label: string;
  /** A second line that belongs to the name of the checkbox. */
  readonly note?: string | undefined;
  readonly checked: boolean;
  readonly disabled?: boolean;
  readonly onChange: (checked: boolean) => void;
  readonly rowRef?: RefObject<View | null> | undefined;
}): ReactElement {
  const styles = usePermissionStyles();
  const toggle = (): void => {
    if (!disabled) onChange(!checked);
  };
  return (
    <Pressable
      {...webSpaceKey(toggle)}
      accessibilityRole="checkbox"
      aria-checked={checked}
      disabled={disabled}
      onPress={toggle}
      ref={rowRef}
      style={[styles.checkRow, disabled ? styles.disabled : undefined]}
    >
      <View style={[styles.box, checked ? styles.boxChecked : undefined]}>
        {checked ? <View style={styles.check} /> : null}
      </View>
      <View style={styles.checkLabel}>
        <Text style={styles.checkText}>{label}</Text>
        {note === undefined ? null : <Text style={styles.muted}>{note}</Text>}
      </View>
    </Pressable>
  );
}

/** One group of checkboxes for each action. `held` are the scopes before the change. */
export function PermissionFields({
  known,
  held,
  selected,
  objects,
  onChange,
  error,
}: {
  readonly known: readonly Permission[];
  readonly held: readonly string[];
  readonly selected: readonly string[];
  /** A choice of objects closes permissions. */
  readonly objects: ObjectChoices;
  readonly onChange: (selected: readonly string[]) => void;
  readonly error: string | undefined;
}): ReactElement {
  const { t, label, list } = useTexts();
  const { t: objectText } = useObjectTexts();
  const styles = usePermissionStyles();
  const form = { permissions: selected, objects };
  const risks = addedRisks(known, held, usablePermissions(known, form));
  return (
    <View style={styles.field}>
      {groupPermissions(known, [...held, ...selected]).map(({ action, scopes }) => (
        <View key={action}>
          <Text accessibilityRole="header" aria-level={3} style={styles.label}>
            {t(`groups.${action}`)}
          </Text>
          {action === 'unknown' ? <Text style={styles.muted}>{t('form.unknownHelp')}</Text> : null}
          {scopes.map((scope) => (
            <CheckRow
              checked={selected.includes(scope)}
              key={scope}
              label={label(scope)}
              note={isClosedByChoice(known, form, scope) ? objectText('closed') : undefined}
              onChange={(checked) => {
                onChange(withPermission(known, selected, scope, checked));
              }}
            />
          ))}
        </View>
      ))}
      <Notice text={error} tone="error" />
      <Notice
        text={risks.length === 0 ? undefined : t('form.risks', { permissions: list(risks) })}
        tone="error"
      />
    </View>
  );
}
