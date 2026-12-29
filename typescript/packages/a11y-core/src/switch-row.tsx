import { useId, type ReactElement } from 'react';
import {
  Platform,
  Pressable,
  StyleSheet,
  Switch,
  Text,
  View,
  type StyleProp,
  type TextStyle,
  type ViewStyle,
} from 'react-native';

/** The colors of the switch in one state. */
export interface SwitchRowStateColors {
  readonly track: string;
  readonly knob: string;
}

/** The colors of the switch. `deriveSwitchColors` from `@baukit/ui-tokens` returns this shape. */
export interface SwitchRowColors {
  readonly on: SwitchRowStateColors;
  readonly off: SwitchRowStateColors;
}

export interface SwitchRowProps {
  /** The visible text, and the name that a screen reader says. */
  readonly label: string;
  /** A second text below the label. A screen reader says it after the state. */
  readonly hint?: string | undefined;
  readonly value: boolean;
  /** Gets the wanted value. */
  readonly onChange: (value: boolean) => void;
  /** A change is being saved. The row is busy, ignores presses and keeps the focus. */
  readonly pending?: boolean | undefined;
  readonly disabled?: boolean | undefined;
  readonly colors: SwitchRowColors;
  readonly style?: StyleProp<ViewStyle>;
  readonly labelStyle?: StyleProp<TextStyle>;
  readonly hintStyle?: StyleProp<TextStyle>;
  readonly testID?: string | undefined;
}

interface KeyPress {
  readonly key: string;
  readonly repeat: boolean;
  preventDefault: () => void;
}

const MIN_HEIGHT = 44;
const ANDROID_MIN_HEIGHT = 48;
const GAP = 12;
const DIMMED = 0.5;
const IS_WEB = Platform.OS === 'web';
const OUTSIDE_TAB_ORDER = IS_WEB ? { inert: true } : {};

/** React Native Web presses a switch with Enter only, and Space would scroll the page. */
function spaceKeyProps(press: () => void): object {
  if (!IS_WEB) return {};
  return {
    onKeyDown: (event: KeyPress) => {
      if (event.key !== ' ') return;
      event.preventDefault();
      if (!event.repeat) press();
    },
  };
}

function SwitchGraphic({
  value,
  colors,
  pending,
  onValueChange,
}: Pick<SwitchRowProps, 'value' | 'colors'> & {
  readonly pending: boolean;
  readonly onValueChange: () => void;
}): ReactElement {
  const webKnob = IS_WEB ? { activeThumbColor: colors.on.knob } : {};
  return (
    <View
      {...OUTSIDE_TAB_ORDER}
      accessibilityElementsHidden
      aria-hidden
      importantForAccessibility="no-hide-descendants"
      style={[styles.graphic, pending && styles.dimmed]}
    >
      <Switch
        {...webKnob}
        ios_backgroundColor={colors.off.track}
        onValueChange={onValueChange}
        thumbColor={value ? colors.on.knob : colors.off.knob}
        trackColor={{ true: colors.on.track, false: colors.off.track }}
        value={value}
      />
    </View>
  );
}

/**
 * A setting that is on or off. The whole row is one control with the role `switch`, at least 44
 * points high and 48 on Android, and the native switch in it takes no touches. The label wraps
 * instead of being cut off, and the row mirrors in right-to-left languages.
 *
 * `value` decides what the row shows, also while a change is pending.
 */
export function SwitchRow({
  label,
  hint,
  value,
  onChange,
  pending = false,
  disabled = false,
  colors,
  style,
  labelStyle,
  hintStyle,
  testID,
}: SwitchRowProps): ReactElement {
  const hintId = useId();
  const press = (): void => {
    if (!disabled && !pending) onChange(!value);
  };
  const minHeight = Platform.OS === 'android' ? ANDROID_MIN_HEIGHT : MIN_HEIGHT;
  const hintProps =
    hint === undefined
      ? {}
      : { accessibilityHint: hint, ...(IS_WEB && { 'aria-describedby': hintId }) };

  return (
    <Pressable
      {...hintProps}
      {...spaceKeyProps(press)}
      aria-busy={pending}
      aria-checked={value}
      aria-label={label}
      disabled={disabled}
      onPress={press}
      role="switch"
      style={[styles.row, { minHeight }, style, disabled && styles.dimmed]}
      testID={testID}
    >
      <View style={styles.texts}>
        <Text style={labelStyle}>{label}</Text>
        {hint === undefined ? null : (
          <Text id={hintId} style={hintStyle}>
            {hint}
          </Text>
        )}
      </View>
      <SwitchGraphic colors={colors} onValueChange={press} pending={pending} value={value} />
    </Pressable>
  );
}

const styles = StyleSheet.create({
  row: {
    alignItems: 'center',
    flexDirection: 'row',
    gap: GAP,
  },
  texts: { flex: 1 },
  graphic: { flexShrink: 0, pointerEvents: 'none' },
  dimmed: { opacity: DIMMED },
});
