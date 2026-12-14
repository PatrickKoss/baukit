import rule from './no-bare-router-back.js';
import { testRule } from './rule-tester.js';

const HOOK = "import { useRouter } from 'expo-router';\n";

testRule('no-bare-router-back', rule, {
  valid: [
    `${HOOK}function Close() { const router = useRouter(); return <B onPress={() => { if (router.canGoBack()) router.back(); else router.replace('/'); }} />; }`,
    `${HOOK}function Close() { const router = useRouter(); const canGoBack = router.canGoBack(); return <B onPress={() => { canGoBack ? router.back() : router.replace('/'); }} />; }`,
    `${HOOK}function Close() { const router = useRouter(); return <B onPress={() => { backOrReplace(router, '/'); }} />; }`,
    "import { useGoBack } from '@baukit/navigation/expo-router'; const Close = () => <B onPress={useGoBack('/')} />;",
    'function Close({ actions }) { actions.back(); }',
    "import { useRouter } from './wizard'; function Close() { const router = useRouter(); router.back(); }",
  ],
  invalid: [
    [
      `${HOOK}function Close() { const router = useRouter(); return <B onPress={() => { router.back(); }} />; }`,
      'fallback',
    ],
    [
      `${HOOK}function Close() { const router = useRouter(); return <B onPress={router.back} />; }`,
      'fallback',
    ],
    [
      `${HOOK}function Close() { const { back } = useRouter(); return <B onPress={back} />; }`,
      'fallback',
    ],
    ["import { router } from 'expo-router'; export const close = () => router.back();", 'fallback'],
    [
      "import { router as navigation } from 'expo-router'; export const close = () => navigation.back();",
      'fallback',
    ],
  ],
});
