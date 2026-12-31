import { Stack, Tabs, useLocalSearchParams, usePathname, useRouter, type Href } from 'expo-router';
import { createContext, useContext, useMemo, useState, type ComponentType } from 'react';
import { Pressable, Text, TextInput, View } from 'react-native';

import {
  fullTabHistory,
  pressSection,
  useGoBack,
  useGoUp,
  useWebHistorySnapshot,
} from '../expo-router.js';

const HREFS = [
  '/',
  '/library',
  '/library?filter=open',
  '/library/7',
  '/library/7?q=1',
  '/library/8',
  '/orders',
  '/orders/history',
  '/orders/receipt',
  '/orders/gift',
  '/plans',
  '/plans?q=1',
  '/settings',
  '/help',
] as const;

interface Session {
  readonly account: string | undefined;
  readonly setAccount: (account: string | undefined) => void;
}

const SessionContext = createContext<Session>({ account: undefined, setAccount: () => undefined });

function Press({ name, onPress }: { readonly name: string; readonly onPress: () => void }) {
  return (
    <Pressable accessibilityRole="button" accessibilityLabel={name} onPress={onPress}>
      <Text>{name}</Text>
    </Pressable>
  );
}

/** The path, and the parameters of this screen that the path does not name. */
function Address() {
  const path = usePathname();
  const segments = path.split('/');
  const query = Object.entries(useLocalSearchParams<Record<string, string>>())
    .filter(([, value]) => !segments.includes(value))
    .map(([name, value]) => `${name}=${value}`);
  return <Text testID="address">{[path, ...query].join(' ')}</Text>;
}

function Screen({ name, parent = '/' }: { readonly name: string; readonly parent?: Href }) {
  const router = useRouter();
  const goBack = useGoBack(parent);
  const goUp = useGoUp(parent);
  const { account, setAccount } = useContext(SessionContext);
  return (
    <View>
      <Text accessibilityRole="header">{name}</Text>
      <Address />
      <Text testID="account">{account}</Text>
      <TextInput accessibilityLabel="Note" />
      <Press name="Back" onPress={goBack} />
      <Press name="Up" onPress={goUp} />
      <Press
        name="Filter q=1"
        onPress={() => {
          router.setParams({ q: '1' });
        }}
      />
      <Press
        name="Open plans of the account"
        onPress={() => {
          router.navigate({ pathname: '/plans', params: { q: account, note: ['private'] } });
        }}
      />
      <Press
        name="Sign out"
        onPress={() => {
          setAccount(undefined);
        }}
      />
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
  const { id, q } = useLocalSearchParams<{ id: string; q?: string }>();
  return <Screen name={q === undefined ? `Item ${id}` : `Item ${id} q${q}`} parent="/library" />;
}

function Filtered({ name }: { readonly name: string }) {
  const { filter } = useLocalSearchParams<{ filter?: string }>();
  return <Screen name={filter === undefined ? name : `${name} ${filter}`} />;
}

function Plans() {
  const { q } = useLocalSearchParams<{ q?: string }>();
  return <Screen name={q === undefined ? 'Plans' : `Plans q${q}`} />;
}

function Files() {
  const { rest } = useLocalSearchParams<{ rest: string | string[] }>();
  return <Screen name={`Files ${String(rest)}`} parent="/library" />;
}

const openOrders: Href = { pathname: '/orders', params: { filter: 'open' } };

const hiddenHeader = { headerShown: false };

function countAppStart(): void {
  Reflect.set(globalThis, 'appStarts', Number(Reflect.get(globalThis, 'appStarts') ?? 0) + 1);
}

function RootLayout() {
  const [account, setAccount] = useState<string | undefined>(
    () => ('sessionStorage' in globalThis ? sessionStorage.getItem('account') : null) ?? 'ada',
  );
  const session = useMemo(() => ({ account, setAccount }), [account]);
  useState(countAppStart);
  useWebHistorySnapshot();
  return (
    <SessionContext value={session}>
      <Stack screenOptions={hiddenHeader}>
        <Stack.Protected guard={account === undefined}>
          <Stack.Screen name="sign-in" />
        </Stack.Protected>
        <Stack.Protected guard={account !== undefined}>
          <Stack.Screen name="(tabs)" />
        </Stack.Protected>
      </Stack>
    </SessionContext>
  );
}

function SignIn() {
  const { setAccount } = useContext(SessionContext);
  return (
    <View>
      <Text accessibilityRole="header">Sign in</Text>
      <Press
        name="Sign in as bob"
        onPress={() => {
          setAccount('bob');
        }}
      />
    </View>
  );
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
  './(tabs)/library/index.tsx': { default: () => <Filtered name="Library" /> },
  './(tabs)/library/[id].tsx': { default: Item },
  './(tabs)/library/files/[...rest].tsx': { default: Files },
  './(tabs)/orders/index.tsx': { default: () => <Filtered name="Orders" /> },
  './(tabs)/orders/history.tsx': {
    default: () => <Screen name="Order history" parent="/orders" />,
  },
  './(tabs)/orders/receipt.tsx': { default: () => <Screen name="Receipt" parent={openOrders} /> },
  './(tabs)/orders/gift.tsx': { default: () => <Screen name="Gift" parent="/library" /> },
  './(tabs)/plans.tsx': { default: Plans },
  './sign-in.tsx': { default: SignIn },
  './settings.tsx': { default: () => <Screen name="Settings" /> },
  './help.tsx': { default: () => <Screen name="Help" parent="/library" /> },
};

/** The route tree as `renderRouter` of `expo-router/testing-library` takes it. */
export const expoRoutes = Object.fromEntries(
  Object.entries(routes).map(([file, module]) => [file.slice(2, -'.tsx'.length), module]),
);

/**
 * Tabs with a stack inside `library`, a folder `orders` without a layout, whose screens are therefore
 * tabs themselves, and two screens above the tabs.
 */
export const expoTree = Object.assign((id: string): unknown => routes[id], {
  keys: () => Object.keys(routes),
  resolve: (id: string) => id,
  id: 'expo-tree',
});
