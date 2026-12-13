import { createTelemetryClient } from '@baukit/telemetry-web';
import type { TelemetryClient, TelemetryFetch } from '@baukit/telemetry-web';

import { APP_VERSION } from './version';

/** The relay route `baukit-http` serves on the API. */
export const TELEMETRY_PATH = '/telemetry/v1/logs';

/** Reports unhandled errors to the API relay. Pass `fetch` only in tests. */
export function createAppTelemetry(baseUrl: string, fetch?: TelemetryFetch): TelemetryClient {
  return createTelemetryClient({
    endpoint: `${baseUrl.replace(/\/+$/, '')}${TELEMETRY_PATH}`,
    appVersion: APP_VERSION,
    ...(fetch === undefined ? {} : { fetch }),
  });
}
