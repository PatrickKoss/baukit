import rule from './secure-store-accessible.js';
import { testRule } from './rule-tester.js';

const STORE = "import * as SecureStore from 'expo-secure-store';\n";
const ACCESS = 'keychainAccessible: SecureStore.WHEN_UNLOCKED_THIS_DEVICE_ONLY';

testRule('secure-store-accessible', rule, {
  valid: [
    `${STORE}SecureStore.setItemAsync(key, value, { ${ACCESS} });`,
    `${STORE}SecureStore.setItemAsync(key, value, { keychainService: 'keys', ${ACCESS} });`,
    `${STORE}const DEVICE_ONLY = { ${ACCESS} } as const; SecureStore.setItemAsync(key, value, DEVICE_ONLY);`,
    `${STORE}const DEVICE_ONLY = { ${ACCESS} }; SecureStore.setItem(key, value, { ...DEVICE_ONLY, requireAuthentication: true });`,
    `${STORE}const storage = (options: Options) => ({ set: (key, value) => SecureStore.setItemAsync(key, value, options) });`,
    `${STORE}import { DEVICE_ONLY } from './keychain'; SecureStore.setItemAsync(key, value, DEVICE_ONLY);`,
    `${STORE}SecureStore.getItemAsync(key); SecureStore.deleteItemAsync(key);`,
    `${STORE}const store = { set: (key, value) => localStorage.setItem(key, value) };`,
    `${STORE}jest.mocked(SecureStore.setItemAsync).mockResolvedValue();`,
    'class Registry { async write(value) { await this.items.setItemAsync(this.key, value); } }',
    "import AsyncStorage from '@react-native-async-storage/async-storage'; AsyncStorage.setItem(key, value);",
  ],
  invalid: [
    [`${STORE}SecureStore.setItemAsync(key, value);`, 'write'],
    [`${STORE}const storage = { set: (k, v) => SecureStore.setItem(k, v) };`, 'write'],
    ["import { setItemAsync as save } from 'expo-secure-store'; save(key, value);", 'write'],
    [`${STORE}SecureStore.setItemAsync(key, value, { keychainService: 'keys' });`, 'write'],
    [
      `${STORE}const OPTIONS = { keychainService: 'keys' }; SecureStore.setItemAsync(key, value, OPTIONS);`,
      'write',
    ],
    [`${STORE}const registry = new RegistryStore(SecureStore, 'registry');`, 'module'],
  ],
});
