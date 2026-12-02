import { describe, expect, it } from 'vitest';

import {
  contentSecurityPolicyTemplate,
  policySlot,
  renderPolicyTemplate,
  resolvePolicySlots,
  unhashedInlineScripts,
} from './index.js';

const slots = {
  api: '@API_URL@',
  issuer: '@OIDC_ISSUER@',
  analytics: '@POSTHOG_HOST@',
  media: '@MEDIA_ORIGIN@',
  suiteHub: '@SUITE_HUB_API_URL@',
  vendorConnect: ['@CLERK_FRONTEND_API@', 'https://api.vendor.example.test'],
  vendorImages: ['https://img.vendor.example.test'],
};
const unset = {
  API_URL: undefined,
  OIDC_ISSUER: undefined,
  POSTHOG_HOST: undefined,
  MEDIA_ORIGIN: undefined,
  SUITE_HUB_API_URL: undefined,
  CLERK_FRONTEND_API: undefined,
};
const bootHash = "'sha256-Ym9vdA=='";

function template(): string {
  return contentSecurityPolicyTemplate({
    styles: 'files',
    origins: slots,
    scriptHashes: [bootHash],
  });
}

describe('policy template', () => {
  it('writes one directive per line with the slots left in', () => {
    expect(template()).toBe(
      [
        "default-src 'self'",
        "script-src 'self' 'sha256-Ym9vdA=='",
        "style-src 'self'",
        "img-src 'self' data: blob: @MEDIA_ORIGIN@ https://img.vendor.example.test",
        "media-src 'self' blob: @MEDIA_ORIGIN@",
        "connect-src 'self' @API_URL@ @OIDC_ISSUER@ @POSTHOG_HOST@ @SUITE_HUB_API_URL@ @CLERK_FRONTEND_API@ https://api.vendor.example.test",
        'frame-src @OIDC_ISSUER@',
        "worker-src 'self'",
        "manifest-src 'self'",
        "object-src 'none'",
        "base-uri 'none'",
        "form-action 'self' @OIDC_ISSUER@",
        "frame-ancestors 'none'",
        'upgrade-insecure-requests',
      ].join('\n'),
    );
  });

  it('rejects a literal origin that is not public HTTPS', () => {
    expect(() =>
      contentSecurityPolicyTemplate({
        styles: 'files',
        origins: { api: '@API_URL@', vendorConnect: ['http://vendor.example.test'] },
        scriptHashes: [],
      }),
    ).toThrow('not an HTTPS origin');
  });

  it('rejects a script source that is not a hash', () => {
    expect(() =>
      contentSecurityPolicyTemplate({
        styles: 'files',
        origins: {},
        scriptHashes: ["'unsafe-inline'"],
      }),
    ).toThrow('not a CSP hash source');
  });

  it('lets the build check find unhashed inline scripts in a template', () => {
    expect(unhashedInlineScripts('<script>boot</script>', template(), () => 'Ym9vdA==')).toEqual(
      [],
    );
    expect(unhashedInlineScripts('<script>other</script>', template(), () => 'b3RoZXI=')).toEqual([
      "'sha256-b3RoZXI='",
    ]);
  });
});

describe('rendering a policy template', () => {
  it('fills every slot with the origin of its value', () => {
    const policy = renderPolicyTemplate(template(), {
      API_URL: 'https://api.example.test/v1',
      OIDC_ISSUER: 'https://login.example.test/realms/product',
      POSTHOG_HOST: 'https://eu.posthog.example.test',
      MEDIA_ORIGIN: 'https://media.example.test',
      SUITE_HUB_API_URL: 'https://hub.example.test',
      CLERK_FRONTEND_API: 'https://api.vendor.example.test',
    });

    expect(policy).toBe(
      "default-src 'self'; script-src 'self' 'sha256-Ym9vdA=='; style-src 'self'; img-src 'self' data: blob: https://media.example.test https://img.vendor.example.test; media-src 'self' blob: https://media.example.test; connect-src 'self' https://api.example.test https://login.example.test https://eu.posthog.example.test https://hub.example.test https://api.vendor.example.test; frame-src https://login.example.test; worker-src 'self'; manifest-src 'self'; object-src 'none'; base-uri 'none'; form-action 'self' https://login.example.test; frame-ancestors 'none'; upgrade-insecure-requests",
    );
  });

  it('drops unset slots and closes a directive they leave empty', () => {
    const policy = renderPolicyTemplate(template(), {
      ...unset,
      API_URL: 'https://api.example.test',
    });

    expect(policy).toBe(
      "default-src 'self'; script-src 'self' 'sha256-Ym9vdA=='; style-src 'self'; img-src 'self' data: blob: https://img.vendor.example.test; media-src 'self' blob:; connect-src 'self' https://api.example.test https://api.vendor.example.test; frame-src 'none'; worker-src 'self'; manifest-src 'self'; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'; upgrade-insecure-requests",
    );
  });

  it('leaves out upgrade-insecure-requests when a value is plain http', () => {
    const policy = renderPolicyTemplate(template(), { ...unset, API_URL: 'http://localhost:8080' });

    expect(policy).toContain(
      "connect-src 'self' http://localhost:8080 https://api.vendor.example.test;",
    );
    expect(policy).not.toContain('upgrade-insecure-requests');
  });

  it('throws for a slot without a value entry', () => {
    expect(() =>
      renderPolicyTemplate('connect-src @API_URL@ @EXTRA@', { API_URL: undefined }),
    ).toThrow('no value for policy slot @EXTRA@');
  });
});

describe('policy slots', () => {
  it('formats a slot name and rejects anything else', () => {
    expect(policySlot('API_URL')).toBe('@API_URL@');
    expect(() => policySlot('api url')).toThrow('not a policy slot name');
  });

  it('resolves slots to origins and keeps literal origins', () => {
    expect(
      resolvePolicySlots(slots, {
        ...unset,
        API_URL: 'http://localhost:8080/api',
        OIDC_ISSUER: 'https://login.example.test/realms/x',
      }),
    ).toEqual({
      api: 'http://localhost:8080',
      issuer: 'https://login.example.test',
      analytics: undefined,
      media: undefined,
      suiteHub: undefined,
      vendorConnect: ['https://api.vendor.example.test'],
      vendorImages: ['https://img.vendor.example.test'],
      vendorScripts: [],
      vendorFrames: [],
    });
  });
});
