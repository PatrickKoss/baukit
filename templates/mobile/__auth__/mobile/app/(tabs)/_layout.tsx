{% raw %}import type { ReactElement } from 'react';
import { Tabs } from 'expo-router';
import { useWindowDimensions } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { getNavigationLayout } from '@baukit/navigation';
import { fullTabHistory } from '@baukit/navigation/expo-router';

import { NavigationBar } from '../../src/navigation-shell';
import { useTheme } from '../../src/theme';

export default function TabLayout(): ReactElement {
  const { theme } = useTheme();
  const { width } = useWindowDimensions();
  const insets = useSafeAreaInsets();
  return (
    <Tabs
      backBehavior="fullHistory"
      UNSTABLE_router={fullTabHistory}
      tabBar={(tabs) => (
        <NavigationBar
          tabs={tabs}
          profile={{ label: 'Profile', initials: 'A', href: '/profile' }}
        />
      )}
      screenOptions={{
        headerShown: false,
        sceneStyle: { backgroundColor: theme.color.background, paddingTop: insets.top },
        tabBarPosition: getNavigationLayout(width) === 'rail' ? 'left' : 'bottom',
      }}
    >
      <Tabs.Screen name="index" options={{ title: 'Today' }} />
      <Tabs.Screen name="workspace" options={{ title: 'Workspace' }} />
      <Tabs.Screen name="profile" options={{ title: 'Profile' }} />
    </Tabs>
  );
}
{% endraw -%}
