import type { SecureStoreOptions } from 'expo-secure-store';

export interface AuthStorage {
  get(key: string): Promise<string | null>;
  set(key: string, value: string, options?: SecureStoreOptions): Promise<void>;
}

export declare const RETURN_PATH_KEY: 'auth:return-path';

export declare const authStorage: AuthStorage;
