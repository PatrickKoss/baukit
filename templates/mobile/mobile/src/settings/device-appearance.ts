import 'expo-sqlite/localStorage/install';
import { createLastUsedAppearance, type LastUsedAppearance } from '@baukit/preferences-core';
import type { TelemetryClient } from '@baukit/telemetry-native';

import { PRODUCT_NAME } from '../product';
import { appearanceDefinitions } from './appearance';

/** The last used mode and colors of this device, for the first paint and the sign-in screen. */
export function createDeviceAppearance(
  telemetry: Pick<TelemetryClient, 'captureError'>,
): LastUsedAppearance {
  return createLastUsedAppearance({
    storage: {
      getItem: (key) => globalThis.localStorage.getItem(key),
      setItem: (key, value) => {
        globalThis.localStorage.setItem(key, value);
      },
    },
    key: `${PRODUCT_NAME}:appearance:v1`,
    definitions: appearanceDefinitions,
    onFailure: (error) => {
      void telemetry.captureError(error);
    },
  });
}
