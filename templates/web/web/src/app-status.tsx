import type { ReactElement, ReactNode } from 'react';
import { TelemetryErrorBoundary, type TelemetryClient } from '@baukit/telemetry-web';

import { apiAvailability, type ApiAvailabilityStore } from './api-availability';
import { statusCopy, unavailableMessage, useApiAvailability } from './api-status';

/** Announces the API cooldown politely; renders nothing while the API is reachable. */
export function ApiUnavailableBanner({
  store = apiAvailability,
}: {
  readonly store?: ApiAvailabilityStore;
}): ReactElement {
  const retryAt = useApiAvailability(store);
  return (
    <div role="status">
      {retryAt === undefined ? null : (
        <p className="status-banner">{unavailableMessage(retryAt)}</p>
      )}
    </div>
  );
}

/** Root error boundary: reports a render error to the API relay, then shows the crash panel. */
export function AppErrorBoundary({
  telemetry,
  children,
}: {
  readonly telemetry: Pick<TelemetryClient, 'captureError'>;
  readonly children: ReactNode;
}): ReactElement {
  return (
    <TelemetryErrorBoundary client={telemetry} fallback={<AppCrashed />}>
      {children}
    </TelemetryErrorBoundary>
  );
}

function AppCrashed(): ReactElement {
  const copy = statusCopy();
  return <FailurePanel id="app-crashed-title" title={copy.crashed} detail={copy.crashedDetail} />;
}

/** Shown instead of the app when `/runtime-config.json` is missing or invalid. */
export function RuntimeConfigFailure(): ReactElement {
  const copy = statusCopy();
  return (
    <FailurePanel
      id="config-unavailable-title"
      title={copy.configUnavailable}
      detail={copy.configUnavailableDetail}
    />
  );
}

function FailurePanel({
  id,
  title,
  detail,
}: {
  readonly id: string;
  readonly title: string;
  readonly detail: string;
}): ReactElement {
  const copy = statusCopy();
  return (
    <main className="shell">
      <section className="panel" role="alert" aria-labelledby={id}>
        <h1 id={id}>{title}</h1>
        <p>{detail}</p>
        <button
          type="button"
          onClick={() => {
            window.location.reload();
          }}
        >
          {copy.reload}
        </button>
      </section>
    </main>
  );
}
