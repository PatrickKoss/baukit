import { useRouter, Stack, Tabs, useLocalSearchParams, type Href } from 'expo-router';
import type { ComponentType } from 'react';
import { Pressable, Text, TextInput, View } from 'react-native';

import {
  fullTabHistory,
  pressSection,
  useGoBack,
  useGoUp,
  useWebHistorySnapshot,
} from '../expo-router.js';

const HREFS = ['/', '/library', '/library/7', '/library/8', '/plans', '/settings'] as const;

function Press({ name, onPress }: { readonly name: string; readonly onPress: () => void }) {
  return (
    <Pressable accessibilityRole="button" accessibilityLabel={name} onPress={onPress}>
      <Text>{name}</Text>
    </Pressable>
  );
}

function Screen({ name, parent = '/' }: { readonly name: string; readonly parent?: Href }) {
  const router = useRouter();
  const goBack = useGoBack(parent);
  const goUp = useGoUp(parent);
  return (
    <View>
      <Text accessibilityRole="header">{name}</Text>
      <TextInput accessibilityLabel="Note" />
      <Press name="Back" onPress={goBack} />
      <Press name="Up" onPress={goUp} />
      {HREFS.map((href) => (
        <View key={href}>
          <Press
            name={`Open ${href}`}
            onPress={() => {
              router.navigate(href);
            }}
          />
          <Press
            name={`Replace with ${href}`}
            onPress={() => {
              router.replace(href);
            }}
          />
        </View>
      ))}
    </View>
  );
}

function Item() {
  const { id } = useLocalSearchParams<{ id: string }>();
  return <Screen name={`Item ${id}`} parent="/library" />;
}

const hiddenHeader = { headerShown: false };

function RootLayout() {
  useWebHistorySnapshot();
  return <Stack screenOptions={hiddenHeader} />;
}

const TabLayout = () => (
  <Tabs
    backBehavior="fullHistory"
    UNSTABLE_router={fullTabHistory}
    screenOptions={hiddenHeader}
    tabBar={(tabBar) => (
      <View>
        {tabBar.state.routes.map(({ key, name }) => (
          <Press
            key={key}
            name={`Section ${name}`}
            onPress={() => {
              pressSection(tabBar, name);
            }}
          />
        ))}
      </View>
    )}
  />
);

const routes: Record<string, { default: ComponentType; unstable_settings?: object }> = {
  './_layout.tsx': { default: RootLayout },
  './(tabs)/_layout.tsx': { default: TabLayout },
  './(tabs)/index.tsx': { default: () => <Screen name="Today" /> },
  './(tabs)/library/_layout.tsx': {
    default: () => <Stack screenOptions={hiddenHeader} />,
    unstable_settings: { initialRouteName: 'index' },
  },
  './(tabs)/library/index.tsx': { default: () => <Screen name="Library" /> },
  './(tabs)/library/[id].tsx': { default: Item },
  './(tabs)/plans.tsx': { default: () => <Screen name="Plans" /> },
  './settings.tsx': { default: () => <Screen name="Settings" /> },
};

/** The route tree as `renderRouter` of `expo-router/testing-library` takes it. */
export const expoRoutes = Object.fromEntries(
  Object.entries(routes).map(([file, module]) => [file.slice(2, -'.tsx'.length), module]),
);

/** Three tabs, a stack inside the second tab, and a screen above the tabs. */
export const expoTree = Object.assign((id: string): unknown => routes[id], {
  keys: () => Object.keys(routes),
  resolve: (id: string) => id,
  id: 'expo-tree',
});
