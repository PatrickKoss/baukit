{% raw %}import type { ReactElement } from 'react';
import { Tabs } from 'expo-router';
import { Text, useWindowDimensions } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { getNavigationLayout } from '@baukit/navigation';
import { fullTabHistory } from '@baukit/navigation/expo-router';
import { useTranslation } from 'react-i18next';

import { NavigationBar } from '../../src/navigation-shell';
import { useProfileMenu } from '../../src/profile-menu';
import { useTheme } from '../../src/theme';

export default function TabLayout(): ReactElement {
  const { theme } = useTheme();
  const { t } = useTranslation('settings');
  const { profile, signOutFailed } = useProfileMenu();
  const { width } = useWindowDimensions();
  const insets = useSafeAreaInsets();
  return (
    <>
      {signOutFailed ? (
        <Text
          accessibilityRole="alert"
          style={{
            backgroundColor: theme.color.background,
            color: theme.color.error,
            padding: theme.space.medium,
            paddingTop: insets.top + theme.space.medium,
          }}
        >
          {t('signOutFailed')}
        </Text>
      ) : null}
      <Tabs
        backBehavior="fullHistory"
        UNSTABLE_router={fullTabHistory}
        tabBar={(tabs) => <NavigationBar tabs={tabs} profile={profile} />}
        screenOptions={{
          headerShown: false,
          sceneStyle: { backgroundColor: theme.color.background, paddingTop: insets.top },
          tabBarPosition: getNavigationLayout(width) === 'rail' ? 'left' : 'bottom',
        }}
      >
        <Tabs.Screen name="index" options={{ title: 'Today' }} />
        <Tabs.Screen name="workspace" options={{ title: 'Workspace' }} />
        <Tabs.Screen name="profile" options={{ title: t('menu.profile') }} />
        <Tabs.Screen name="settings" options={{ title: t('menu.settings') }} />
      </Tabs>
    </>
  );
}
{% endraw -%}
