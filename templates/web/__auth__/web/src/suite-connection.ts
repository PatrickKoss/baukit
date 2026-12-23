import {
  createSuiteOAuthStorage,
  deleteSuiteOAuthRecord,
  type SuiteKeyValuePort,
} from '@baukit/suite-client/oauth-storage';

import { PRODUCT_NAME } from './product';

const tabStorage: SuiteKeyValuePort = {
  get: (key) => Promise.resolve(sessionStorage.getItem(key)),
  set: (key, value) => {
    sessionStorage.setItem(key, value);
    return Promise.resolve();
  },
  delete: (key) => {
    sessionStorage.removeItem(key);
    return Promise.resolve();
  },
};

/** The `storage` of `createSuiteRuntime`. The local erasure deletes what it holds for this profile. */
export function suiteConnectionStorage(
  profileId: string,
): ReturnType<typeof createSuiteOAuthStorage> {
  return createSuiteOAuthStorage(tabStorage, { product: PRODUCT_NAME, subject: profileId });
}

export function eraseSuiteConnection(profileId: string): Promise<void> {
  return deleteSuiteOAuthRecord(tabStorage, { product: PRODUCT_NAME, subject: profileId });
}
