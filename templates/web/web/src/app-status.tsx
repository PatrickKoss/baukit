import type { ReactElement } from 'react';
import { FailureScreen } from '@baukit/telemetry-web';

import { apiAvailability, type ApiAvailabilityStore } from './api-availability';
import { useLanguage } from './localization/language';
import { statusCopy, unavailableMessage, useApiAvailability } from './api-status';

/** Announces the API cooldown politely; renders nothing while the API is reachable. */
export function ApiUnavailableBanner({
  store = apiAvailability,
}: {
  readonly store?: ApiAvailabilityStore;
}): ReactElement {
  useLanguage();
  const retryAt = useApiAvailability(store);
  return (
    <div role="status">
      {retryAt === undefined ? null : (
        <p className="status-banner">{unavailableMessage(retryAt)}</p>
      )}
    </div>
  );
}

/** Shown instead of the app when `/runtime-config.json` is missing or invalid. */
export function RuntimeConfigFailure(): ReactElement {
  const copy = statusCopy();
  return (
    <FailureScreen
      title={copy.configUnavailable}
      detail={copy.configUnavailableDetail}
      reload={copy.reload}
    />
  );
}
