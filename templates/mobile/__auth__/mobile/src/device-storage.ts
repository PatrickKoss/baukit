import * as SecureStore from 'expo-secure-store';

/** Small records that outlive a sign-out, one per key. They never hold a token. */
export const deviceStorage = {
  get: (key: string): Promise<string | null> => SecureStore.getItemAsync(key),
  set: (key: string, value: string): Promise<void> =>
    SecureStore.setItemAsync(key, value, {
      keychainAccessible: SecureStore.WHEN_UNLOCKED_THIS_DEVICE_ONLY,
    }),
  delete: (key: string): Promise<void> => SecureStore.deleteItemAsync(key),
};
