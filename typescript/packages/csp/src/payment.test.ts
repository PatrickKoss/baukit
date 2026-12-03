import { createHash } from 'node:crypto';

import { describe, expect, it } from 'vitest';

import {
  contentSecurityPolicy,
  contentSecurityPolicyTemplate,
  hashSource,
  integrityValue,
  paymentPageContentSecurityPolicy,
  paymentPageContentSecurityPolicyTemplate,
  type PaymentPageOptions,
  policySlot,
  renderPolicyTemplate,
  reportingEndpoints,
} from './index.js';

function digest(algorithm: string, text: string): string {
  return createHash(algorithm).update(text, 'utf8').digest('base64');
}

function directives(policy: string): Map<string, string[]> {
  return new Map(
    policy.split(';').map((part) => {
      const [name = '', ...values] = part.trim().split(' ');
      return [name, values];
    }),
  );
}

const reporting = { endpoint: '/csp-reports', group: 'baukit-csp' };
const entry = integrityValue(digest('sha384', 'entry chunk'));
const inline = hashSource(digest('sha256', 'window.boot = true;'));
const options: PaymentPageOptions = {
  providerFrames: ['https://fields.payments.example.test'],
  connect: ['https://api.example.test'],
  scriptHashes: [inline],
  scriptIntegrity: [entry],
  reporting,
};

describe('payment page policy', () => {
  it('runs only first-party scripts pinned by integrity and frames only the provider', () => {
    const policy = directives(paymentPageContentSecurityPolicy(options));

    expect(policy.get('default-src')).toEqual(["'none'"]);
    expect(policy.get('script-src')).toEqual(["'self'", inline, `'${entry}'`]);
    expect(policy.get('frame-src')).toEqual(['https://fields.payments.example.test']);
    expect(policy.get('connect-src')).toEqual(["'self'", 'https://api.example.test']);
    expect(policy.get('style-src')).toEqual(["'self'"]);
    expect(policy.get('form-action')).toEqual(["'self'"]);
    expect(policy.get('frame-ancestors')).toEqual(["'none'"]);
    expect(policy.get('object-src')).toEqual(["'none'"]);
    expect(policy.get('base-uri')).toEqual(["'none'"]);
    expect(policy.get('report-uri')).toEqual(['/csp-reports']);
    expect(policy.get('report-to')).toEqual(['baukit-csp']);
    expect(policy.has('upgrade-insecure-requests')).toBe(true);
  });

  it('allows a provider loader script only when listed', () => {
    const withLoader = directives(
      paymentPageContentSecurityPolicy({
        ...options,
        providerScripts: ['https://js.payments.example.test'],
      }),
    );

    expect(withLoader.get('script-src')).toContain('https://js.payments.example.test');
    expect(directives(paymentPageContentSecurityPolicy(options)).get('script-src')).not.toContain(
      'https://js.payments.example.test',
    );
  });

  it('keeps runtime slots in a template and refuses them in a header value', () => {
    const slotted = { ...options, connect: [policySlot('API_URL')] };
    const template = paymentPageContentSecurityPolicyTemplate(slotted);

    expect(renderPolicyTemplate(template, { API_URL: 'https://api.example.test/v1' })).toBe(
      paymentPageContentSecurityPolicy(options),
    );
    expect(() => paymentPageContentSecurityPolicy(slotted)).toThrow('no value for policy slot');
  });

  it('refuses a page without a provider frame or without script integrity', () => {
    expect(() => paymentPageContentSecurityPolicy({ ...options, providerFrames: [] })).toThrow(
      'provider frame',
    );
    expect(() => paymentPageContentSecurityPolicy({ ...options, scriptIntegrity: [] })).toThrow(
      'integrity of every first-party script',
    );
  });

  it('refuses plain HTTP or loopback provider origins, bad hashes and bad reporting', () => {
    expect(() =>
      paymentPageContentSecurityPolicy({
        ...options,
        providerFrames: ['http://fields.example.test'],
      }),
    ).toThrow('not an HTTPS origin');
    expect(() =>
      paymentPageContentSecurityPolicy({ ...options, providerScripts: ['https://localhost'] }),
    ).toThrow('loopback origin');
    expect(() =>
      paymentPageContentSecurityPolicy({ ...options, scriptHashes: ["'unsafe-inline'"] }),
    ).toThrow('not a CSP hash source');
    expect(() =>
      paymentPageContentSecurityPolicy({ ...options, scriptIntegrity: ['sha1-abc'] }),
    ).toThrow('not an integrity value');
    expect(() =>
      paymentPageContentSecurityPolicy({
        ...options,
        reporting: { endpoint: 'http://reports.example.test', group: 'baukit-csp' },
      }),
    ).toThrow('not a same-origin path or HTTPS URL');
  });
});

describe('violation reporting', () => {
  it('adds report-uri and report-to to the app policy only when asked', () => {
    const base = { styles: 'files', origins: {}, scriptHashes: [] } as const;

    expect(directives(contentSecurityPolicy({ ...base, reporting })).get('report-to')).toEqual([
      'baukit-csp',
    ]);
    expect(directives(contentSecurityPolicy(base)).has('report-uri')).toBe(false);
  });

  it('keeps the endpoint through a policy template and its rendering', () => {
    const template = contentSecurityPolicyTemplate({
      styles: 'files',
      origins: { api: policySlot('API_URL') },
      scriptHashes: [],
      reporting,
    });

    const policy = directives(
      renderPolicyTemplate(template, { API_URL: 'https://api.example.test' }),
    );

    expect(policy.get('report-uri')).toEqual(['/csp-reports']);
    expect(policy.get('report-to')).toEqual(['baukit-csp']);
  });

  it('formats the Reporting-Endpoints header and refuses unsafe names', () => {
    expect(reportingEndpoints(reporting)).toBe('baukit-csp="/csp-reports"');
    expect(reportingEndpoints({ endpoint: 'https://reports.example.test/csp', group: 'csp' })).toBe(
      'csp="https://reports.example.test/csp"',
    );
    expect(() => reportingEndpoints({ endpoint: '/csp-reports', group: 'a b' })).toThrow(
      'not a reporting group name',
    );
    expect(() => reportingEndpoints({ endpoint: '/csp"; x', group: 'csp' })).toThrow(
      'not a same-origin path or HTTPS URL',
    );
  });
});
