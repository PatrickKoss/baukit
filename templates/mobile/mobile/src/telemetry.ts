import * as Crypto from 'expo-crypto';
import { createTelemetryClient } from '@baukit/telemetry-native';
import type { RandomBytes, TelemetryClient, TelemetryFetch } from '@baukit/telemetry-native';

import { APP_VERSION } from './app-version';

/** The relay route `baukit-http` serves on the API. */
export const TELEMETRY_PATH = '/telemetry/v1/logs';

interface AppTelemetryOverrides {
  readonly fetch?: TelemetryFetch;
  readonly randomBytes?: RandomBytes;
}

/** Reports unhandled errors to the API relay. Pass overrides only in tests. */
export function createAppTelemetry(
  baseUrl: string,
  overrides: AppTelemetryOverrides = {},
): TelemetryClient {
  return createTelemetryClient({
    endpoint: `${baseUrl.replace(/\/+$/, '')}${TELEMETRY_PATH}`,
    appVersion: APP_VERSION,
    randomBytes: overrides.randomBytes ?? Crypto.getRandomBytes,
    ...(overrides.fetch === undefined ? {} : { fetch: overrides.fetch }),
  });
}
