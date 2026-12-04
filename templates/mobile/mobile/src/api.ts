import Constants from 'expo-constants';
import * as Network from 'expo-network';
import { OriginCooldown, createApiRuntime, trackNetworkConnectivity } from '@baukit/api-runtime';
import type { FetchImplementation } from '@baukit/api-runtime';

import { apiAvailability, trackApiAvailability } from './api-availability';
import { createAppTelemetry } from './telemetry';

export interface Item {
  readonly id: string;
  readonly name: string;
}

const configuredBaseUrl: unknown = Constants.expoConfig?.extra?.['apiBaseUrl'];
const baseUrl =
  typeof configuredBaseUrl === 'string'
    ? configuredBaseUrl
    : __DEV__
      ? 'http://localhost:{{ context.api_host_port }}'
      : '';

/** One cooldown for every runtime that calls this API, so a `Retry-After` from any of them blocks all. */
export const apiCooldown = new OriginCooldown(
  { isOffline: () => connectivity.isOffline() },
  Date.now,
);
const connectivity = trackNetworkConnectivity(Network, () => {
  apiCooldown.reconnected();
});

export const telemetry = createAppTelemetry(baseUrl);

const api = createApiRuntime({
  baseUrl,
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
  return (
    typeof value === 'object' &&
    value !== null &&
    typeof (value as Record<string, unknown>)['id'] === 'string' &&
    typeof (value as Record<string, unknown>)['name'] === 'string'
  );
}
