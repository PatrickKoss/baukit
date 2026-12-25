import { isOneOf, isRecord, isStringArray } from '@baukit/type-guards';

import type { ApiRequestInit, FetchImplementation } from './index.js';

export type ConsentRequestInit = Pick<ApiRequestInit, 'signal' | 'passNetworkHold'>;

export interface ConsentRecord {
  readonly purpose: string;
  readonly decision: 'granted' | 'withdrawn';
  readonly policyVersion: string;
  readonly source: 'user' | 'global_privacy_control';
}

export interface ConsentState {
  readonly policyVersion: string;
  readonly consents: readonly ConsentRecord[];
}

const isDecision = isOneOf(['granted', 'withdrawn']);
const isSource = isOneOf(['user', 'global_privacy_control']);

/** The current policy version and the caller's latest decision per purpose. */
export async function readConsents(
  fetch: FetchImplementation,
  init: ConsentRequestInit,
): Promise<ConsentState> {
  const response = await fetch('/me/consents', init);
  const value: unknown = await response.json();
  if (!isConsentState(value)) throw invalidResponse();
  return value;
}

/** Stores a decision under the policy version the user saw. */
export async function storeConsent(
  fetch: FetchImplementation,
  { purpose, decision, policyVersion }: Omit<ConsentRecord, 'source'>,
  init: ConsentRequestInit,
): Promise<readonly ConsentRecord[]> {
  const response = await fetch(`/me/consents/${encodeURIComponent(purpose)}`, {
    ...init,
    method: 'PUT',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ decision, policyVersion }),
  });
  const value: unknown = await response.json();
  if (!isConsentRecords(value)) throw invalidResponse();
  return value;
}

function invalidResponse(): TypeError {
  return new TypeError('The API returned an invalid consent response.');
}

function isConsentState(value: unknown): value is ConsentState {
  return (
    isRecord(value) &&
    typeof value['policyVersion'] === 'string' &&
    isStringArray(value['purposes']) &&
    isStringArray(value['exempt']) &&
    isConsentRecords(value['consents'])
  );
}

function isConsentRecords(value: unknown): value is readonly ConsentRecord[] {
  return Array.isArray(value) && value.every(isConsentRecord);
}

function isConsentRecord(value: unknown): value is ConsentRecord {
  return (
    isRecord(value) &&
    typeof value['purpose'] === 'string' &&
    isDecision(value['decision']) &&
    typeof value['policyVersion'] === 'string' &&
    isSource(value['source'])
  );
}
