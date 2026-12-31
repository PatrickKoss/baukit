{% raw %}import type { ReactElement } from 'react';
import { Tabs } from 'expo-router';
import { Text, useWindowDimensions } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { getNavigationLayout } from '@baukit/navigation';
import { fullTabHistory, pageOfOneRecord } from '@baukit/navigation/expo-router';
import { useTranslation } from 'react-i18next';

import { NavigationBar } from '../../src/navigation-shell';
import { useTheme } from '../../src/theme';

export default function TabLayout(): ReactElement {
  const { theme } = useTheme();
  const { t } = useTranslation(['settings', 'navigation']);
  const { width } = useWindowDimensions();
  const insets = useSafeAreaInsets();
  return (
    <Tabs
      backBehavior="fullHistory"
      UNSTABLE_router={fullTabHistory}
      screenLayout={pageOfOneRecord}
      tabBar={(tabs) => (
        <NavigationBar
          tabs={tabs}
          profile={{
            label: t('menu.settings'),
            initials: 'A',
            renderAvatar: ({ size }) => (
              <Text style={{ ...theme.font.regular, color: theme.color.text, fontSize: size }}>
                ⚙
              </Text>
            ),
            href: '/settings',
          }}
        />
      )}
      screenOptions={{
        headerShown: false,
        sceneStyle: { backgroundColor: theme.color.background, paddingTop: insets.top },
        tabBarPosition: getNavigationLayout(width) === 'rail' ? 'left' : 'bottom',
      }}
    >
      <Tabs.Screen name="index" options={{ title: t('navigation:today') }} />
      <Tabs.Screen name="workspace" options={{ title: t('navigation:workspace') }} />
      <Tabs.Screen name="settings" options={{ title: t('menu.settings') }} />
    </Tabs>
  );
}
{% endraw -%}
