import * as Network from 'expo-network';
import { OriginCooldown, createApiRuntime, trackNetworkConnectivity } from '@baukit/api-runtime';
import type { FetchImplementation } from '@baukit/api-runtime';
import { isRecord } from '@baukit/type-guards';

import { apiBaseUrl } from './api-base-url';
import { apiAvailability, trackApiAvailability } from './api-availability';
import { createAppTelemetry } from './telemetry';

export interface Item {
  readonly id: string;
  readonly name: string;
}

/** One cooldown for every runtime that calls this API, so a `Retry-After` seen by one holds for all. */
export const apiCooldown = new OriginCooldown(
  { isOffline: () => connectivity.isOffline() },
  Date.now,
);
const connectivity = trackNetworkConnectivity(Network, () => {
  apiCooldown.reconnected();
});

export const telemetry = createAppTelemetry(apiBaseUrl);

const api = createApiRuntime({
  baseUrl: apiBaseUrl,
  traceparentProvider: telemetry.traceparentProvider,
  cooldown: apiCooldown,
  environment: __DEV__ ? 'development' : 'production',
});
const apiFetch = trackApiAvailability(api.fetch, apiAvailability);

export async function listItems(fetch: FetchImplementation = apiFetch): Promise<readonly Item[]> {
  const response = await fetch('/items');
  return parseItems(await response.json());
}

function parseItems(value: unknown): readonly Item[] {
  if (!Array.isArray(value) || !value.every(isItem)) {
    throw new TypeError('The API returned an invalid items response.');
  }
  return value;
}

function isItem(value: unknown): value is Item {
  return isRecord(value) && typeof value['id'] === 'string' && typeof value['name'] === 'string';
}
