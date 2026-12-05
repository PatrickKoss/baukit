import { useState } from 'react';
import type { ConsentState } from '@baukit/analytics-core';

import { analytics } from './analytics';

export interface Consent {
  readonly consent: ConsentState;
  readonly choose: (next: ConsentState) => void;
}

/** The analytics consent choice, kept in sync with the analytics client. */
export function useConsent(): Consent {
  const [consent, setConsent] = useState<ConsentState>(analytics.consent);
  return {
    consent,
    choose: (next) => {
      analytics.setConsent(next);
      setConsent(next);
    },
  };
}
