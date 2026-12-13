import rule from './tabs-back-behavior.js';
import { testRule } from './rule-tester.js';

const EXPO = "import { Tabs } from 'expo-router';\n";

testRule('tabs-back-behavior', rule, {
  valid: [
    `${EXPO}const Layout = () => <Tabs backBehavior="fullHistory"><Tabs.Screen name="index" /></Tabs>;`,
    `${EXPO}const Layout = (props) => <Tabs {...props} />;`,
    "import { Tabs } from './tabs'; const Panel = () => <Tabs />;",
  ],
  invalid: [
    [`${EXPO}const Layout = () => <Tabs screenOptions={options} />;`, 'missing'],
    [
      "import { Tabs as ExpoTabs } from 'expo-router'; const Layout = () => <ExpoTabs />;",
      'missing',
    ],
  ],
});
