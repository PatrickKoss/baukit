import { createApiRuntime } from '@baukit/api-runtime';
import type { ApiRequestInit, FetchImplementation } from '@baukit/api-runtime';
import { isRecord } from '@baukit/type-guards';

import { apiAvailability, trackApiAvailability } from './api-availability';
import { runtimeConfig } from './runtime-config';
import { createAppTelemetry } from './telemetry';

export interface Item {
  readonly id: string;
  readonly name: string;
}

const baseUrl = runtimeConfig().apiUrl;

export const telemetry = createAppTelemetry(baseUrl);

const api = createApiRuntime({
  baseUrl,
  environment: import.meta.env.MODE,
  traceparentProvider: telemetry.traceparentProvider,
});
const apiFetch = trackApiAvailability(api.fetch, apiAvailability);

export async function listItems(
  init: ApiRequestInit = {},
  fetch: FetchImplementation = apiFetch,
): Promise<readonly Item[]> {
  const response = await fetch('/items', init);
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
