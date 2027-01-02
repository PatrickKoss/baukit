import type { ReactNode, RefObject } from 'react';
import { View, useWindowDimensions, type ViewStyle } from 'react-native';
import {
  getNavigationBarHeight,
  navigationMatches,
  resolveActiveMenuEntry,
  type NavigationProfile,
} from './index.js';
import {
  Avatar,
  compactVisualStyle,
  follow,
  Target,
  type RovingItemProps,
} from './native-primitives.js';
import { styles } from './native-styles.js';
import { barMetrics, type Navigate, type NavigationTheme } from './native-theme.js';
import { useProfileAvatar } from './profile-avatar.js';

interface ProfileProps<Route extends string> {
  readonly open: boolean;
  readonly onOpen: () => void;
  readonly triggerRef: RefObject<View | null>;
  readonly id: string;
  readonly profile: NavigationProfile<Route>;
  readonly theme: NavigationTheme;
  readonly bar: boolean;
  readonly collapsed: boolean;
  readonly pathname: string;
  readonly onNavigate: Navigate<Route>;
  readonly roving: RovingItemProps;
  readonly entryStyle: ViewStyle;
  readonly labelScale: number;
  readonly minWidth: number | undefined;
}
export function profileIsActive(profile: NavigationProfile<string>, pathname: string): boolean {
  return profile.href !== undefined
    ? navigationMatches({ ...profile, id: 'profile' }, pathname)
    : resolveActiveMenuEntry(profile.menu, pathname) !== null;
}
export function Profile<Route extends string>({
  profile,
  open,
  onOpen,
  triggerRef,
  id,
  theme,
  bar,
  collapsed,
  pathname,
  onNavigate,
  roving,
  entryStyle,
  labelScale,
  minWidth,
}: ProfileProps<Route>): ReactNode {
  const { fontScale } = useWindowDimensions();
  const active = profileIsActive(profile, pathname);
  const avatar = useProfileAvatar(profile);
  return (
    <View style={bar ? entryStyle : styles.profile} testID="navigation-profile">
      <Target
        label={profile.label}
        name={avatar.name}
        subtitle={profile.subtitle}
        selected={active}
        theme={theme}
        bar={bar}
        labelScale={labelScale}
        minWidth={minWidth}
        collapsed={collapsed}
        roving={roving}
        triggerRef={triggerRef}
        {...(profile.href === undefined
          ? { expanded: open, controls: id, menu: true }
          : { href: profile.href })}
        onPress={(event) => {
          if (profile.href !== undefined) follow(profile.href, event, onNavigate);
          else onOpen();
        }}
      >
        <Avatar
          profile={profile}
          avatar={avatar}
          active={active}
          theme={theme}
          style={bar ? compactVisualStyle(fontScale) : undefined}
        />
      </Target>
    </View>
  );
}

export function useNavigationBarHeight(
  bottomInset = 0,
  theme?: NavigationTheme,
  slotHeight = 0,
): number {
  const { fontScale } = useWindowDimensions();
  return getNavigationBarHeight(fontScale, bottomInset, { ...barMetrics(theme), slotHeight });
}
