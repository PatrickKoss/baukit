import rule from './no-hidden-parameter-tab.js';
import { testRule } from './rule-tester.js';

const EXPO = "import { Tabs, Stack } from 'expo-router';\n";

testRule('no-hidden-parameter-tab', rule, {
  valid: [
    `${EXPO}const tab = <Tabs.Screen name="library" options={{ href: null }} />;`,
    `${EXPO}const tab = <Tabs.Screen name="[team]" options={{ title: 'Team' }} />;`,
    `${EXPO}const screen = <Stack.Screen name="[id]" options={{ href: null }} />;`,
    'const tab = <Tabs.Screen name="[id]" options={{ href: null }} />;',
  ],
  invalid: [
    [`${EXPO}const tab = <Tabs.Screen name="library/[id]" options={{ href: null }} />;`, 'hidden'],
    [
      `${EXPO}const tab = <Tabs.Screen name={'[id]'} options={wide ? { href: null } : {}} />;`,
      'hidden',
    ],
  ],
});
