import type { SecureStoragePort } from '@baukit/auth-native';

import type { SignInClient } from './port';

export interface SignInClientHookOptions {
  readonly storage: SecureStoragePort;
  readonly storageKeyPrefix: string;
  readonly scheme: string;
  readonly enabled?: boolean;
  readonly now?: () => number;
}

export function decorateSignInClient(
  base: SignInClient,
  _options: SignInClientHookOptions,
): SignInClient {
  return base;
}
