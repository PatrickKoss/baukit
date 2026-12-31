import * as Network from 'expo-network';
import {
  OriginCooldown,
  trackNetworkConnectivity,
  type AccountBoundFetch,
  type ApiRequestInit,
  type FetchImplementation,
} from '@baukit/api-runtime';
import { isRecord } from '@baukit/type-guards';

import { createAuthenticatedApiRuntime } from './authenticated-api';
import { apiBaseUrl } from './api-base-url';
import { apiSessionSubject } from './api-session';
import { authClient } from './auth';
import { apiAvailability, trackApiAvailability } from './api-availability';
import { otherErasures } from './erased-profiles';
import { createAppTelemetry } from './telemetry';

export interface Item {
  readonly id: string;
  readonly name: string;
}

export interface CurrentUser {
  readonly id: string;
  readonly subject: string;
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
authClient.subscribeFailure?.((failure) => {
  void telemetry.captureError(failure, { componentName: 'SignIn' });
});

const api = createAuthenticatedApiRuntime({
  auth: authClient,
  traceparentProvider: telemetry.traceparentProvider,
  sessionSubject: apiSessionSubject,
  baseUrl: apiBaseUrl,
  environment: __DEV__ ? 'development' : 'production',
  cooldown: apiCooldown,
  onOtherProfileErased: otherErasures.report,
});
export const apiFetch: AccountBoundFetch = Object.assign(
  trackApiAvailability(api.fetch, apiAvailability),
  { accountBound: api.fetch.accountBound },
);

export async function listItems(
  init: ApiRequestInit = {},
  fetch: FetchImplementation = apiFetch,
): Promise<readonly Item[]> {
  const response = await fetch('/items', init);
  return parseItems(await response.json());
}

export async function currentUser(
  init: ApiRequestInit = {},
  fetch: FetchImplementation = apiFetch,
): Promise<CurrentUser> {
  const response = await fetch('/me', init);
  const value: unknown = await response.json();
  if (!isCurrentUser(value)) {
    throw new TypeError('The API returned an invalid current-user response.');
  }
  return value;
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

function isCurrentUser(value: unknown): value is CurrentUser {
  return isRecord(value) && typeof value['id'] === 'string' && typeof value['subject'] === 'string';
}
