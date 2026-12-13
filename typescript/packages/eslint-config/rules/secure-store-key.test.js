import rule from './secure-store-key.js';
import { testRule } from './rule-tester.js';

const STORE = "import * as SecureStore from 'expo-secure-store';\n";
const WRAPPER = "import { authStorage, type AuthStorage } from './secure-storage';\n";
const PORT =
  'interface SecureStoragePort { get(key: string): Promise<string | null> } declare const storage: SecureStoragePort;\n';

testRule(
  'secure-store-key',
  rule,
  {
    valid: [
      `${STORE}SecureStore.getItemAsync('app.session-v1_token');`,
      `${STORE}declare const id: string; SecureStore.getItemAsync(\`app.session.\${id}\`);`,
      `${STORE}declare const key: string; SecureStore.deleteItemAsync(key);`,
      `${STORE}declare const keys: string[]; for (const key of keys) SecureStore.deleteItemAsync(\`app.\${key}\`);`,
      `${STORE}const { key } = { key: 'session', label: 'app:session' }; SecureStore.deleteItemAsync(key);`,
      "localStorage.getItem('app:session'); new Map<string, string>().get('app:session');",
      "import AsyncStorage from '@react-native-async-storage/async-storage'; AsyncStorage.getItem('app:session');",
      `${WRAPPER}authStorage.get('auth.return-path');`,
      `${WRAPPER}authStorage.set('auth.return-path', '/plans?from=a:b');`,
      `${PORT}storage.get('auth.return-path');`,
    ],
    invalid: [
      [`${STORE}SecureStore.getItemAsync('app:session');`, 'key'],
      [`${STORE}SecureStore.setItemAsync('@app/session', value, options);`, 'key'],
      [`${STORE}const KEY = 'app:session' as const; SecureStore.deleteItemAsync(KEY);`, 'key'],
      ["import { getItem as read } from 'expo-secure-store'; read('app session');", 'key'],
      [`${STORE}declare const id: string; SecureStore.getItemAsync(\`app:\${id}\`);`, 'key'],
      [
        `${STORE}const PREFIX = 'app:'; declare const id: string; SecureStore.getItemAsync(\`\${PREFIX}\${id}\`);`,
        'key',
      ],
      [
        `${STORE}declare const id: string; SecureStore.getItemAsync(\`app.\${encodeURIComponent(id)}\`);`,
        'key',
      ],
      [
        `${WRAPPER}export function open(subject: string, storage: AuthStorage = authStorage) { const key = \`app:\${subject}:v1\`; return storage.get(key); }`,
        'key',
      ],
      [
        `${WRAPPER}import { RETURN_PATH_KEY } from './secure-storage'; authStorage.get(RETURN_PATH_KEY);`,
        'key',
      ],
      [`${PORT}storage.get('auth:return-path');`, 'key'],
    ],
  },
  { typed: true },
);
