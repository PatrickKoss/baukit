import { afterEach, describe, expect, it, vi } from 'vitest';

import { AnalyticsClient } from './client.js';
import {
  browserGlobalPrivacyControl,
  captureAllowed,
  DEFAULT_CONSENT_POLICY,
  navigatorGlobalPrivacyControl,
  parseConsentPolicy,
  secGpcOptOut,
  type ConsentPolicy,
} from './privacy-signals.js';
import { InMemoryTransport } from './transports.js';
import type { AnalyticsClientOptions, EventAllowlist } from './types.js';

interface ProductEvent {
  name: 'step_viewed';
  properties: { step: number };
}

const allowlist = { step_viewed: ['step'] } as const satisfies EventAllowlist<ProductEvent>;
const USER_ID = '10000000-0000-4000-8000-000000000001';

function createClient(
  overrides: Partial<AnalyticsClientOptions<ProductEvent>> = {},
): AnalyticsClient<ProductEvent> {
  return new AnalyticsClient<ProductEvent>({
    context: {
      schema_version: 1,
      app: 'example-app',
      app_version: '1.0.0',
      platform: 'web',
      environment: 'test',
      locale: 'en-GB',
    },
    allowlist,
    uuidFactory: () => '00000000-0000-4000-8000-000000000001',
    development: false,
    flushBatchSize: 100,
    flushIntervalMs: 60_000,
    ...overrides,
  });
}

const step = { name: 'step_viewed', properties: { step: 1 } } as const;

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('Sec-GPC header', () => {
  it('accepts only the value 1', () => {
    expect(secGpcOptOut('1')).toBe(true);
    expect(secGpcOptOut(' 1 ')).toBe(true);
    expect(secGpcOptOut(['1'])).toBe(true);
    for (const value of ['0', '', 'true', '11', ['1', '1'], 1, true, undefined, null, {}]) {
      expect(secGpcOptOut(value)).toBe(false);
    }
  });
});

describe('navigator.globalPrivacyControl', () => {
  it('counts only the boolean true', () => {
    expect(navigatorGlobalPrivacyControl({ globalPrivacyControl: true })).toBe(true);
    for (const value of [false, 'true', 1, undefined, null]) {
      expect(navigatorGlobalPrivacyControl({ globalPrivacyControl: value })).toBe(false);
    }
    expect(navigatorGlobalPrivacyControl(undefined)).toBe(false);
    expect(navigatorGlobalPrivacyControl('navigator')).toBe(false);
  });

  it('reads the global navigator on every call', () => {
    vi.stubGlobal('navigator', { globalPrivacyControl: true });
    expect(browserGlobalPrivacyControl()).toBe(true);
    vi.stubGlobal('navigator', { globalPrivacyControl: false });
    expect(browserGlobalPrivacyControl()).toBe(false);
  });
});

describe('consent policy', () => {
  it('parses configuration and rejects free text and overlaps', () => {
    const parsed = parseConsentPolicy({
      purpose: 'analytics',
      exemptPurposes: ['necessary'],
      globalPrivacyControlPurposes: ['sale', 'share'],
    });
    expect(parsed).toEqual({
      purpose: 'analytics',
      exemptPurposes: ['necessary'],
      globalPrivacyControlPurposes: ['sale', 'share'],
    });
    expect(parseConsentPolicy({ purpose: 'analytics' })).toEqual({
      purpose: 'analytics',
      exemptPurposes: [],
      globalPrivacyControlPurposes: [],
    });
    for (const bad of [
      null,
      [],
      { purpose: 'Analytics' },
      { purpose: 'analytics', exemptPurposes: 'necessary' },
      { purpose: 'analytics', exemptPurposes: ['jane@example.com'] },
      { purpose: 'analytics', globalPrivacyControlPurposes: [1] },
      { purpose: 'sale', exemptPurposes: ['sale'], globalPrivacyControlPurposes: ['sale'] },
    ]) {
      expect(() => parseConsentPolicy(bad)).toThrow(TypeError);
    }
  });

  it('lets GPC win over a grant, and exemptions skip the grant', () => {
    const covered: ConsentPolicy = DEFAULT_CONSENT_POLICY;
    expect(captureAllowed(true, covered, false)).toBe(true);
    expect(captureAllowed(true, covered, true)).toBe(false);
    expect(captureAllowed(false, covered, false)).toBe(false);

    const exempt = parseConsentPolicy({ purpose: 'necessary', exemptPurposes: ['necessary'] });
    expect(captureAllowed(false, exempt, false)).toBe(true);
    expect(captureAllowed(false, exempt, true)).toBe(true);

    const uncovered = parseConsentPolicy({
      purpose: 'analytics',
      globalPrivacyControlPurposes: ['sale'],
    });
    expect(captureAllowed(true, uncovered, true)).toBe(true);
  });
});

describe('AnalyticsClient with Global Privacy Control', () => {
  it('suppresses capture, identify and alias when navigator sends the signal', () => {
    vi.stubGlobal('navigator', { globalPrivacyControl: true });
    const client = createClient({ transport: new InMemoryTransport<ProductEvent>() });
    client.setConsent('granted');
    client.capture(step);
    client.identify(USER_ID);
    client.alias(client.anonymousId, USER_ID);
    expect(client.captureAllowed).toBe(false);
    expect(client.pendingCount).toBe(0);
    expect(client.userId).toBeUndefined();

    vi.stubGlobal('navigator', { globalPrivacyControl: false });
    client.capture(step);
    expect(client.pendingCount).toBe(1);
  });

  it('suppresses capture when a server passes the Sec-GPC header', async () => {
    const transport = new InMemoryTransport<ProductEvent>();
    const client = createClient({ transport, globalPrivacyControl: secGpcOptOut('1') });
    client.setConsent('granted');
    client.capture(step);
    await client.flush();
    expect(transport.envelopes).toHaveLength(0);

    const allowed = createClient({ transport, globalPrivacyControl: secGpcOptOut('0') });
    allowed.setConsent('granted');
    allowed.capture(step);
    await allowed.flush();
    expect(transport.envelopes).toHaveLength(1);
  });

  it('stops a queued flush once the signal appears', async () => {
    let signal = false;
    const transport = new InMemoryTransport<ProductEvent>();
    const client = createClient({ transport, globalPrivacyControl: () => signal });
    client.setConsent('granted');
    client.capture(step);
    signal = true;
    await client.flush();
    expect(transport.envelopes).toHaveLength(0);
  });

  it('captures an exempt purpose without a grant but never a covered one', () => {
    const exempt = createClient({
      consentPolicy: parseConsentPolicy({ purpose: 'necessary', exemptPurposes: ['necessary'] }),
      globalPrivacyControl: true,
    });
    exempt.capture(step);
    expect(exempt.consent).toBe('unknown');
    expect(exempt.pendingCount).toBe(1);

    const needsConsent = createClient({ globalPrivacyControl: false });
    needsConsent.capture(step);
    expect(needsConsent.pendingCount).toBe(0);
  });

  it('rejects an invalid policy at construction', () => {
    const policy = {
      purpose: 'sale',
      exemptPurposes: ['sale'],
      globalPrivacyControlPurposes: ['sale'],
    };
    expect(() => createClient({ consentPolicy: policy })).toThrow(TypeError);
  });
});
