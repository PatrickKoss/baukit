import { createTelemetryClient } from '@baukit/telemetry-web';
import type { TelemetryClient, TelemetryFetch } from '@baukit/telemetry-web';

/** The relay route `baukit-http` serves on the API. */
export const TELEMETRY_PATH = '/telemetry/v1/logs';
const APP_VERSION = '0.1.0';

/** Reports unhandled errors to the API relay. Pass `fetch` only in tests. */
export function createAppTelemetry(baseUrl: string, fetch?: TelemetryFetch): TelemetryClient {
  return createTelemetryClient({
    endpoint: `${baseUrl.replace(/\/+$/, '')}${TELEMETRY_PATH}`,
    appVersion: APP_VERSION,
    ...(fetch === undefined ? {} : { fetch }),
  });
}
