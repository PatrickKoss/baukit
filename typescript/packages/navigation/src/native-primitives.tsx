import { useState, type ComponentPropsWithRef, type ReactNode, type RefObject } from 'react';
import {
  Image,
  Platform,
  Pressable,
  Text,
  View,
  type GestureResponderEvent,
  type NativeSyntheticEvent,
  type StyleProp,
  type ViewStyle,
} from 'react-native';
import type { useRovingMenu } from '@baukit/a11y-core';
import {
  getNavigationBarVisualHeight,
  NAVIGATION_BAR_DIMENSIONS,
  NAVIGATION_DIMENSIONS,
  type NavigationProfile,
} from './index.js';
import { styles } from './native-styles.js';
import {
  barTextStyle,
  subtitleTextStyle,
  textStyle,
  type Navigate,
  type NavigationTheme,
} from './native-theme.js';
import type { ProfileAvatar } from './profile-avatar.js';

export type RovingItemProps = ReturnType<ReturnType<typeof useRovingMenu>['itemProps']>;

type FocusablePressableProps = Omit<ComponentPropsWithRef<typeof Pressable>, 'style'> & {
  readonly theme: NavigationTheme;
  readonly selected?: boolean;
  readonly unfocusedBorderColor?: string;
  readonly minWidth?: number | undefined;
  readonly style?: StyleProp<ViewStyle>;
};
function showsFocusRing(event: NativeSyntheticEvent<unknown>): boolean {
  if (Platform.OS !== 'web') return true;
  const target = (event.nativeEvent as { target?: unknown } | undefined)?.target;
  return !(target instanceof Element) || target.matches(':focus-visible');
}
function focusBorderColor(
  theme: NavigationTheme,
  focused: boolean,
  selected: boolean,
  unfocused: string | undefined,
): string {
  if (!focused) return unfocused ?? 'transparent';
  return selected ? theme.activeText : theme.focus;
}
export function targetSize(): number {
  return Platform.OS === 'android'
    ? NAVIGATION_DIMENSIONS.androidTarget
    : NAVIGATION_DIMENSIONS.target;
}

export function FocusablePressable({
  theme,
  selected = false,
  unfocusedBorderColor,
  minWidth,
  style,
  onFocus,
  onBlur,
  ...props
}: FocusablePressableProps): ReactNode {
  const [focused, setFocused] = useState(false);
  const size = targetSize();
  return (
    <Pressable
      {...props}
      onFocus={(event) => {
        setFocused(showsFocusRing(event));
        onFocus?.(event);
      }}
      onBlur={(event) => {
        setFocused(false);
        onBlur?.(event);
      }}
      style={[
        style,
        {
          minHeight: size,
          minWidth: minWidth ?? size,
          borderWidth: NAVIGATION_BAR_DIMENSIONS.targetBorder,
          borderColor: focusBorderColor(theme, focused, selected, unfocusedBorderColor),
        },
      ]}
    />
  );
}

export function isModifiedPress(event: GestureResponderEvent): boolean {
  const native: unknown = event.nativeEvent;
  if (typeof native !== 'object' || native === null) return false;
  return (
    ('button' in native && native.button !== undefined && native.button !== 0) ||
    ('metaKey' in native && native.metaKey === true) ||
    ('ctrlKey' in native && native.ctrlKey === true) ||
    ('shiftKey' in native && native.shiftKey === true) ||
    ('altKey' in native && native.altKey === true)
  );
}
export function webLink(
  href: string,
  active: boolean,
): { href?: string; 'aria-current'?: 'page' | undefined } {
  return Platform.OS === 'web'
    ? { href, 'aria-current': active ? ('page' as const) : undefined }
    : {};
}
function webCurrent(active: boolean): { 'aria-current'?: 'true' } {
  return Platform.OS === 'web' && active ? { 'aria-current': 'true' } : {};
}
export function follow<Route extends string>(
  href: Route,
  event: GestureResponderEvent,
  onNavigate: Navigate<Route>,
): void {
  if (isModifiedPress(event)) return;
  event.preventDefault();
  onNavigate(href);
}

interface TargetProps {
  readonly label: string;
  /** For assistive technology, instead of the label and the subtitle. */
  readonly name?: string;
  readonly subtitle?: string | undefined;
  readonly selected?: boolean;
  readonly ancestor?: boolean;
  readonly expanded?: boolean;
  readonly controls?: string;
  readonly menu?: boolean;
  readonly href?: string;
  readonly onPress: (event: GestureResponderEvent) => void;
  readonly theme: NavigationTheme;
  readonly bar?: boolean;
  /** Of the label in the bar. */
  readonly labelScale?: number;
  readonly minWidth?: number | undefined;
  readonly collapsed?: boolean;
  readonly children: ReactNode;
  readonly roving?: RovingItemProps;
  readonly triggerRef?: RefObject<View | null>;
  readonly testID?: string;
}

function activeMarker(selected: boolean, ancestor: boolean): 'ancestor' | 'page' | 'false' {
  if (!selected) return 'false';
  return ancestor ? 'ancestor' : 'page';
}

function targetName({
  name,
  label,
  subtitle,
}: Pick<TargetProps, 'name' | 'label' | 'subtitle'>): string {
  if (name !== undefined) return name;
  return subtitle === undefined ? label : `${label}, ${subtitle}`;
}

function webTargetProps({
  name,
  label,
  collapsed = false,
  controls,
  menu = false,
}: Pick<TargetProps, 'name' | 'label' | 'collapsed' | 'controls' | 'menu'>): Record<
  string,
  string | undefined
> {
  if (Platform.OS !== 'web') return {};
  return {
    title: collapsed ? (name ?? label) : undefined,
    'aria-controls': controls,
    'aria-haspopup': menu ? 'menu' : undefined,
  };
}

function labelColor(theme: NavigationTheme, selected: boolean, ancestor: boolean): string {
  if (ancestor) return theme.ancestorText;
  return selected ? theme.activeText : theme.text;
}

interface TargetLabelProps {
  readonly label: string;
  readonly subtitle: string | undefined;
  readonly selected: boolean;
  readonly ancestor: boolean;
  readonly bar: boolean;
  readonly labelScale: number | undefined;
  readonly theme: NavigationTheme;
}
function TargetLabel({
  label,
  subtitle,
  selected,
  ancestor,
  bar,
  labelScale = 1,
  theme,
}: TargetLabelProps): ReactNode {
  const open = selected && !ancestor;
  return (
    <View style={styles.labelGroup}>
      <Text
        allowFontScaling={!bar}
        numberOfLines={1}
        style={{
          ...(bar ? barTextStyle(theme, open, labelScale) : textStyle(theme, open)),
          color: labelColor(theme, selected, ancestor),
        }}
      >
        {Platform.OS === 'web' && !bar && subtitle !== undefined ? `${label} ` : label}
      </Text>
      {!bar && subtitle !== undefined ? (
        <Text numberOfLines={1} style={subtitleTextStyle(theme)}>
          {subtitle}
        </Text>
      ) : null}
    </View>
  );
}

export function Target(props: TargetProps): ReactNode {
  const { label, subtitle, href, theme, roving, triggerRef, children } = props;
  const selected = props.selected ?? false;
  const ancestor = props.ancestor ?? false;
  const bar = props.bar ?? false;
  const collapsed = props.collapsed ?? false;
  return (
    <FocusablePressable
      theme={theme}
      minWidth={props.minWidth}
      selected={selected && !ancestor}
      {...{ dataSet: { active: activeMarker(selected, ancestor) } }}
      {...roving}
      {...(href === undefined ? webCurrent(selected) : webLink(href, selected))}
      {...webTargetProps(props)}
      accessibilityLabel={targetName(props)}
      accessibilityRole={href === undefined ? 'button' : 'link'}
      accessibilityState={{ selected }}
      aria-expanded={props.expanded}
      ref={(node) => {
        roving?.ref(node);
        if (triggerRef !== undefined) triggerRef.current = node;
      }}
      onPress={props.onPress}
      testID={props.testID}
      style={[
        styles.target,
        bar ? styles.barTarget : styles.railTarget,
        collapsed && styles.collapsedTarget,
        {
          borderRadius: theme.radius,
          gap: theme.spacing,
          backgroundColor: selected && !ancestor ? theme.activeBackground : theme.background,
        },
      ]}
    >
      {children}
      {!collapsed ? (
        <TargetLabel
          label={label}
          subtitle={subtitle}
          selected={selected}
          ancestor={ancestor}
          bar={bar}
          labelScale={props.labelScale}
          theme={theme}
        />
      ) : null}
    </FocusablePressable>
  );
}
export function Decorative({
  children,
  style,
}: {
  readonly children: ReactNode;
  readonly style?: StyleProp<ViewStyle>;
}): ReactNode {
  return (
    <View
      style={style}
      accessible={false}
      accessibilityElementsHidden
      importantForAccessibility="no-hide-descendants"
      aria-hidden
    >
      {children}
    </View>
  );
}

export function compactVisualStyle(fontScale: number): ViewStyle {
  return { height: getNavigationBarVisualHeight(fontScale), justifyContent: 'center' };
}

export function Avatar({
  profile,
  avatar,
  active,
  theme,
  style,
}: {
  readonly profile: NavigationProfile<string>;
  readonly avatar: ProfileAvatar;
  readonly active: boolean;
  readonly theme: NavigationTheme;
  readonly style?: StyleProp<ViewStyle>;
}): ReactNode {
  if (profile.renderAvatar !== undefined) {
    return (
      <Decorative style={style}>
        {profile.renderAvatar({ active, size: NAVIGATION_DIMENSIONS.avatar })}
      </Decorative>
    );
  }
  return (
    <Decorative style={style}>
      {avatar.imageUrl !== undefined ? (
        <Image
          source={{ uri: avatar.imageUrl }}
          onError={avatar.onImageError}
          style={styles.avatar}
        />
      ) : (
        <View
          style={[
            styles.avatar,
            { backgroundColor: active ? theme.background : theme.activeBackground },
          ]}
        >
          <Text allowFontScaling={false} style={{ ...textStyle(theme), color: theme.activeText }}>
            {Platform.OS === 'web' ? `${profile.initials} ` : profile.initials}
          </Text>
        </View>
      )}
    </Decorative>
  );
}
