{% raw %}import type { ReactElement } from 'react';
import { Text, useWindowDimensions } from 'react-native';
import { usePathname, useRouter } from 'expo-router';
import {
  AppNavigation,
  SectionPicker,
  type NavigationIcon,
  type NavigationIconState,
  type NavigationTheme,
  type NavigationTypography,
} from '@baukit/navigation/native';
import {
  getNavigationLayout,
  resolveActiveNavigation,
  type NavigationItem,
  type NavigationProfile,
} from '@baukit/navigation';
import { pressSection, type SectionTabs } from '@baukit/navigation/expo-router';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import type { AppRoute } from './routes';
import { useTheme, type AppTheme } from './theme';
import { useTranslation } from 'react-i18next';
import { accentTint } from '@baukit/ui-tokens';

function NavigationGlyph({
  active,
  size,
  glyph,
}: NavigationIconState & { readonly glyph: string }) {
  const { theme } = useTheme();
  return (
    <Text
      style={{
        ...theme.font.regular,
        fontSize: size,
        color: active ? theme.color.accentText : theme.color.text,
      }}
    >
      {glyph}
    </Text>
  );
}
const homeIcon: NavigationIcon = (state) => <NavigationGlyph {...state} glyph="⌂" />;
const itemsIcon: NavigationIcon = (state) => <NavigationGlyph {...state} glyph="☷" />;
/** The `id` of each item is the name of its route in `app/(tabs)`. */
function useNavigationItems() {
  const { t } = useTranslation('navigation');
  const workspace: NavigationItem<AppRoute, NavigationIcon> = {
    id: 'workspace',
    label: t('workspace'),
    href: '/workspace/items',
    icon: itemsIcon,
    children: [
      { id: 'items', label: t('items'), href: '/workspace/items' },
      { id: 'privacy', label: t('privacy'), href: '/workspace/privacy' },
    ],
  };
  const items: readonly NavigationItem<AppRoute, NavigationIcon>[] = [
    { id: 'index', label: t('today'), href: '/', icon: homeIcon },
    workspace,
  ];
  const labels = {
    label: t('primary'),
    collapseLabel: t('collapse'),
    expandLabel: t('expand'),
    closeLabel: t('close'),
  };
  return { items, workspace, labels };
}

function navigationTypography({ regular, bold }: AppTheme['font']): NavigationTypography {
  return {
    ...regular,
    ...(bold.fontFamily === undefined ? {} : { activeFontFamily: bold.fontFamily }),
    ...(bold.fontWeight === undefined ? {} : { activeFontWeight: bold.fontWeight }),
  };
}

function useNavigationTheme(): NavigationTheme {
  const { theme } = useTheme();
  return {
    background: theme.color.surface,
    text: theme.color.text,
    muted: theme.color.muted,
    danger: theme.color.error,
    activeBackground: accentTint(theme.color.accent, theme.color.surface),
    activeText: theme.color.accentText,
    ancestorText: theme.color.accentText,
    border: theme.color.border,
    focus: theme.color.focus,
    spacing: theme.space.small,
    radius: theme.radius.button,
    typography: navigationTypography(theme.font),
  };
}
export function NavigationBar({
  tabs,
  profile,
}: {
  readonly tabs: SectionTabs;
  readonly profile?: NavigationProfile<AppRoute>;
}): ReactElement {
  const { items, labels } = useNavigationItems();
  const router = useRouter();
  const pathname = usePathname();
  const theme = useNavigationTheme();
  const insets = useSafeAreaInsets();
  const { width } = useWindowDimensions();
  const openItem = resolveActiveNavigation(items, pathname).item;
  const open = (href: AppRoute) => {
    const { item } = resolveActiveNavigation(items, href);
    const isOtherSection = item !== null && item !== openItem;
    if (isOtherSection && getNavigationLayout(width) === 'bar') pressSection(tabs, item.id);
    else router.navigate(href);
  };
  return (
    <AppNavigation
      {...labels}
      items={items}
      pathname={pathname}
      onNavigate={(href, options) => {
        if (options?.replace === true) router.replace(href);
        else open(href);
      }}
      theme={theme}
      insets={insets}
      width={width}
      {...(profile === undefined ? {} : { profile })}
    />
  );
}
export function WorkspacePicker(): ReactElement {
  const { workspace, labels } = useNavigationItems();
  const router = useRouter();
  const pathname = usePathname();
  const theme = useNavigationTheme();
  return (
    <SectionPicker
      item={workspace}
      closeLabel={labels.closeLabel}
      pathname={pathname}
      onNavigate={(href, options) => {
        if (options?.replace === true) router.replace(href);
        else router.navigate(href);
      }}
      theme={theme}
    />
  );
}
{% endraw -%}
