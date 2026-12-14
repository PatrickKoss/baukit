import { useEffect, useSyncExternalStore } from 'react';
import type { ConsentState } from '@baukit/analytics-core';
import {
  AccountConsent,
  consentSubject,
  type AccountConsentSnapshot,
  type ConsentNotice,
} from '@baukit/api-runtime/consent';

import { analytics } from './analytics';
import { apiFetch } from './api';
import { PRODUCT_NAME } from './product';

export const accountConsent = new AccountConsent({
  analytics,
  fetch: apiFetch,
  storage: {
    getItem: (key) => localStorage.getItem(key),
    setItem: (key, value) => {
      localStorage.setItem(key, value);
    },
  },
  storageKey: `${PRODUCT_NAME}:account-consent:v1`,
});

export const consentNoticeText: Readonly<Record<ConsentNotice, string>> = {
  policy_changed: 'The privacy policy changed. Please choose again.',
  global_privacy_control: 'Your browser asks sites not to track you, so analytics is off.',
  not_saved: 'We could not confirm your choice with the server.',
};

export interface Consent extends AccountConsentSnapshot {
  readonly choose: (next: ConsentState) => void;
  /** Reads the account's choice from the server again. Missing while there is no confirmed account. */
  readonly refresh: (() => void) | undefined;
}

const UNCONFIRMED: AccountConsentSnapshot = {
  consent: 'unknown',
  notice: 'not_saved',
  loading: false,
};

/** The analytics choice of the signed-in account, or of this browser while signed out. */
export function useConsent(
  signedIn: boolean,
  accountId: string | undefined,
  sessionUnavailable = false,
): Consent {
  useEffect(() => {
    void accountConsent.follow(consentSubject(signedIn, accountId));
  }, [accountId, signedIn]);
  useEffect(() => {
    const refresh = (): void => {
      if (document.visibilityState === 'visible') void accountConsent.refresh();
    };
    document.addEventListener('visibilitychange', refresh);
    return () => {
      document.removeEventListener('visibilitychange', refresh);
    };
  }, []);
  const snapshot = useSyncExternalStore(accountConsent.subscribe, accountConsent.getSnapshot);
  const unreachable = sessionUnavailable && accountId === undefined;
  return {
    ...(unreachable && snapshot.loading ? UNCONFIRMED : snapshot),
    choose: (next) => {
      void accountConsent.choose(next);
    },
    refresh: unreachable
      ? undefined
      : () => {
          void accountConsent.refresh();
        },
  };
}
