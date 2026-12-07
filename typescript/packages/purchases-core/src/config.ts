import { isRecord } from '@baukit/type-guards';

import { createNoopPurchasesPort } from './noop.js';
import type { PurchasesPort } from './port.js';

export interface PurchasesConfig {
  readonly apiKey: string | null;
  readonly offeringId: string | null;
}

const PLATFORM_KEYS: Readonly<Record<string, string>> = {
  ios: 'iosApiKey',
  android: 'androidApiKey',
};

function text(value: unknown): string | null {
  return typeof value === 'string' && value.trim() !== '' ? value.trim() : null;
}

/** Reads the `revenueCat` entry of the Expo config's `extra`. */
export function readPurchasesConfig(extra: unknown, platform: string): PurchasesConfig {
  const configured = isRecord(extra) ? extra['revenueCat'] : undefined;
  const revenueCat = isRecord(configured) ? configured : {};
  const keyName = PLATFORM_KEYS[platform];
  return {
    apiKey: keyName === undefined ? null : text(revenueCat[keyName]),
    offeringId: text(revenueCat['offeringId']),
  };
}

/** Without an API key the port reports purchases as unavailable. */
export function createPurchasesPort(
  config: PurchasesConfig,
  revenueCat: (apiKey: string) => PurchasesPort,
): PurchasesPort {
  return config.apiKey === null ? createNoopPurchasesPort() : revenueCat(config.apiKey);
}
