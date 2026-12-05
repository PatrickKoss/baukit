import { isRecord, isStringArray } from '@baukit/type-guards';

/**
 * Which purposes the client captures for, which need no consent, and which a Global Privacy
 * Control signal opts out of. Products load it from configuration, because the rule for exempt
 * purposes may move from TDDDG section 25 into GDPR Art. 88a.
 */
export interface ConsentPolicy {
  /** The purpose this client captures for. */
  readonly purpose: string;
  /** Purposes that need no consent, such as strictly necessary measurement. */
  readonly exemptPurposes: readonly string[];
  /** Purposes a `Sec-GPC: 1` request or `navigator.globalPrivacyControl` opts out of. */
  readonly globalPrivacyControlPurposes: readonly string[];
}

/** Analytics needs consent, and a GPC signal opts out of analytics, sale and share. */
export const DEFAULT_CONSENT_POLICY: ConsentPolicy = Object.freeze({
  purpose: 'analytics',
  exemptPurposes: Object.freeze([]),
  globalPrivacyControlPurposes: Object.freeze(['analytics', 'sale', 'share']),
});

const PURPOSE_PATTERN = /^[a-z0-9._:-]{1,64}$/;

function isPurpose(value: unknown): value is string {
  return typeof value === 'string' && PURPOSE_PATTERN.test(value);
}

function purposeList(value: unknown, field: string): readonly string[] {
  if (value === undefined) {
    return [];
  }
  if (!isStringArray(value) || !value.every(isPurpose)) {
    throw new TypeError(`consent policy ${field} must be an array of purpose codes`);
  }
  return Object.freeze([...value]);
}

/**
 * Parses a consent policy from untrusted configuration such as JSON. A purpose may not be both
 * exempt and covered by Global Privacy Control.
 */
export function parseConsentPolicy(input: unknown): ConsentPolicy {
  if (!isRecord(input) || !isPurpose(input['purpose'])) {
    throw new TypeError('consent policy needs a purpose code');
  }
  const exemptPurposes = purposeList(input['exemptPurposes'], 'exemptPurposes');
  const globalPrivacyControlPurposes = purposeList(
    input['globalPrivacyControlPurposes'],
    'globalPrivacyControlPurposes',
  );
  if (exemptPurposes.some((purpose) => globalPrivacyControlPurposes.includes(purpose))) {
    throw new TypeError('a purpose cannot be both exempt and covered by Global Privacy Control');
  }
  return Object.freeze({ purpose: input['purpose'], exemptPurposes, globalPrivacyControlPurposes });
}

/**
 * Reads `globalPrivacyControl` from a navigator-like value. Only the boolean `true` is a
 * signal; anything else, including a missing navigator, is none.
 */
export function navigatorGlobalPrivacyControl(navigator: unknown): boolean {
  return isRecord(navigator) && navigator['globalPrivacyControl'] === true;
}

/** Whether a `Sec-GPC` header value is the opt-out signal. The specification defines only `1`. */
export function secGpcOptOut(value: unknown): boolean {
  const single = Array.isArray(value) && value.length === 1 ? (value as unknown[])[0] : value;
  return typeof single === 'string' && single.trim() === '1';
}

/** The browser's signal, read on every call so a toggled setting applies at once. */
export function browserGlobalPrivacyControl(): boolean {
  return navigatorGlobalPrivacyControl(Reflect.get(globalThis, 'navigator'));
}

/**
 * Whether capture for the policy's purpose may run. A GPC signal suppresses a covered purpose
 * even after a grant; an exempt purpose needs no grant; any other purpose needs one.
 */
export function captureAllowed(
  consentGranted: boolean,
  policy: ConsentPolicy,
  globalPrivacyControl: boolean,
): boolean {
  if (globalPrivacyControl && policy.globalPrivacyControlPurposes.includes(policy.purpose)) {
    return false;
  }
  return consentGranted || policy.exemptPurposes.includes(policy.purpose);
}

export function globalPrivacyControlSource(
  option: boolean | (() => boolean) | undefined,
): () => boolean {
  if (option === undefined) {
    return browserGlobalPrivacyControl;
  }
  if (typeof option === 'function') {
    return option;
  }
  return () => option;
}
