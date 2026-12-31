{% raw %}import type { ReactElement } from 'react';
import { Tabs } from 'expo-router';
import { Text, useWindowDimensions } from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { getNavigationLayout } from '@baukit/navigation';
import { fullTabHistory, pageOfOneRecord } from '@baukit/navigation/expo-router';
import { useTranslation } from 'react-i18next';

import { BelowNotice } from '../../src/below-notice';
import { NavigationBar } from '../../src/navigation-shell';
import { useProfileMenu } from '../../src/profile-menu';
import { useTheme } from '../../src/theme';

export default function TabLayout(): ReactElement {
  const { theme } = useTheme();
  const { t } = useTranslation(['settings', 'navigation']);
  const { profile, signInStopped, signOutFailed, signingOut } = useProfileMenu();
  const showsNotice = signingOut || signOutFailed || signInStopped;
  const failure = signOutFailed ? 'signOutFailed' : 'signInStopped';
  const { width } = useWindowDimensions();
  const insets = useSafeAreaInsets();
  return (
    <>
      {showsNotice ? (
        <Text
          accessibilityRole={signingOut ? undefined : 'alert'}
          accessibilityLiveRegion="polite"
          style={{
            ...theme.font.regular,
            backgroundColor: theme.color.background,
            color: signingOut ? theme.color.text : theme.color.error,
            padding: theme.space.medium,
            paddingTop: insets.top + theme.space.medium,
          }}
        >
          {t(signingOut ? 'signingOut' : failure)}
        </Text>
      ) : null}
      <BelowNotice shown={showsNotice}>
        <Tabs
          backBehavior="fullHistory"
          UNSTABLE_router={fullTabHistory}
          screenLayout={pageOfOneRecord}
          tabBar={(tabs) => <NavigationBar tabs={tabs} profile={profile} />}
          screenOptions={{
            headerShown: false,
            sceneStyle: {
              backgroundColor: theme.color.background,
              paddingTop: showsNotice ? 0 : insets.top,
            },
            tabBarPosition: getNavigationLayout(width) === 'rail' ? 'left' : 'bottom',
          }}
        >
          <Tabs.Screen name="index" options={{ title: t('navigation:today') }} />
          <Tabs.Screen name="workspace" options={{ title: t('navigation:workspace') }} />
          <Tabs.Screen name="profile" options={{ title: t('menu.profile') }} />
          <Tabs.Screen name="settings" options={{ title: t('menu.settings') }} />
        </Tabs>
      </BelowNotice>
    </>
  );
}
{% endraw -%}
