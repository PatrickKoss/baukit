import { useEffect, useMemo, useSyncExternalStore } from 'react';
import { AppState } from 'react-native';
import AsyncStorage from '@react-native-async-storage/async-storage';
import type { ConsentState } from '@baukit/analytics-core';
import { HydratedAnalyticsStorage } from '@baukit/analytics-posthog-native/storage';
import {
  AccountConsent,
  consentSubject,
  type AccountConsentSnapshot,
} from '@baukit/api-runtime/consent';
import { retryableOnce } from '@baukit/async';
import { useAsyncData } from '@baukit/async/react';

import { loadAnalytics } from './analytics';
import { apiFetch } from './api';
import { PRODUCT_NAME } from './product';

const storageKey = `${PRODUCT_NAME}:account-consent:v1`;

export const loadAccountConsent = retryableOnce(async () => {
  const [analytics, storage] = await Promise.all([
    loadAnalytics(),
    HydratedAnalyticsStorage.load({ persistence: AsyncStorage, persistentKeys: [storageKey] }),
  ]);
  return new AccountConsent({ analytics, fetch: apiFetch, storage, storageKey });
});

const LOADING: AccountConsentSnapshot = { consent: 'unknown', notice: undefined, loading: true };
const UNREAD: AccountConsentSnapshot = { consent: 'unknown', notice: 'not_saved', loading: false };
const loadingSnapshot = (): AccountConsentSnapshot => LOADING;
const subscribeToNothing = () => (): void => undefined;

export interface AccountAnalyticsConsent extends AccountConsentSnapshot {
  readonly setConsent: (consent: ConsentState) => Promise<void>;
  /** Asks the server again, for a press. Missing while the profile has to load first. */
  readonly refresh: (() => void) | undefined;
}

async function setConsent(consent: ConsentState): Promise<void> {
  await (await loadAccountConsent()).choose(consent);
}

/** The analytics choice of the signed-in account. */
export function useAccountConsent(
  signedIn: boolean,
  profileId: string | undefined,
  profileFailed = false,
): AccountAnalyticsConsent {
  const { latest: accountConsent, state, reload } = useAsyncData(loadAccountConsent);
  useEffect(() => {
    void accountConsent?.follow(consentSubject(signedIn, profileId));
  }, [accountConsent, profileId, signedIn]);
  useEffect(() => {
    const subscription = AppState.addEventListener('change', (state) => {
      if (state === 'active') void accountConsent?.refresh();
    });
    return () => {
      subscription.remove();
    };
  }, [accountConsent]);
  const snapshot = useSyncExternalStore(
    accountConsent?.subscribe ?? subscribeToNothing,
    accountConsent?.getSnapshot ?? loadingSnapshot,
  );
  const storageFailed = state.status === 'failed';
  return useMemo(() => {
    if (storageFailed) return { ...UNREAD, setConsent, refresh: reload };
    if (profileFailed && snapshot.loading) return { ...UNREAD, setConsent, refresh: undefined };
    return {
      ...snapshot,
      setConsent,
      refresh: () => void accountConsent?.refresh({ passNetworkHold: true }),
    };
  }, [accountConsent, profileFailed, reload, snapshot, storageFailed]);
}
