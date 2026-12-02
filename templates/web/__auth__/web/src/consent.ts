import type { FetchImplementation } from '@baukit/api-runtime';

export type ConsentDecision = 'granted' | 'withdrawn';

export interface ConsentRecord {
  readonly purpose: string;
  readonly decision: ConsentDecision;
  readonly policyVersion: string;
  readonly source: 'user' | 'global_privacy_control';
  readonly recordedAt: string;
}

export interface ConsentState {
  readonly policyVersion: string;
  readonly purposes: readonly string[];
  readonly exempt: readonly string[];
  readonly consents: readonly ConsentRecord[];
}

/** The caller's policy and latest decision per purpose, from `GET /me/consents`. */
export async function consentState(fetch: FetchImplementation): Promise<ConsentState> {
  const response = await fetch('/me/consents');
  const value: unknown = await response.json();
  if (!isConsentState(value)) {
    throw new TypeError('The API returned an invalid consent response.');
  }
  return value;
}

/**
 * Records a grant or withdrawal for `purpose` under the policy version the user saw and returns
 * the latest decision per purpose. The API answers 409 `consent_policy_version_stale` when the
 * policy changed since.
 */
export async function decideConsent(
  fetch: FetchImplementation,
  purpose: string,
  decision: ConsentDecision,
  policyVersion: string,
): Promise<readonly ConsentRecord[]> {
  const response = await fetch(`/me/consents/${encodeURIComponent(purpose)}`, {
    method: 'PUT',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ decision, policyVersion }),
  });
  const value: unknown = await response.json();
  if (!Array.isArray(value) || !value.every(isConsentRecord)) {
    throw new TypeError('The API returned an invalid consent response.');
  }
  return value;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function isStringList(value: unknown): value is readonly string[] {
  return Array.isArray(value) && value.every((entry) => typeof entry === 'string');
}

function isConsentRecord(value: unknown): value is ConsentRecord {
  return (
    isRecord(value) &&
    typeof value['purpose'] === 'string' &&
    (value['decision'] === 'granted' || value['decision'] === 'withdrawn') &&
    typeof value['policyVersion'] === 'string' &&
    (value['source'] === 'user' || value['source'] === 'global_privacy_control') &&
    typeof value['recordedAt'] === 'string'
  );
}

function isConsentState(value: unknown): value is ConsentState {
  return (
    isRecord(value) &&
    typeof value['policyVersion'] === 'string' &&
    isStringList(value['purposes']) &&
    isStringList(value['exempt']) &&
    Array.isArray(value['consents']) &&
    value['consents'].every(isConsentRecord)
  );
}
