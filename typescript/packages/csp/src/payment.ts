/**
 * The policy for a page that embeds a payment provider's hosted fields in an iframe (PCI DSS
 * 4.0.1 SAQ A, requirements 6.4.3 and 11.6.1). The page runs only its own scripts, each pinned by
 * Subresource Integrity, frames only the provider, and reports every violation.
 */
import { integritySource } from './integrity.js';
import { assertHashSources, assertProductionOrigins } from './policy.js';
import { reportingDirectives, type CspReporting } from './reporting.js';

export interface PaymentPageOptions {
  /** Origins of the provider's hosted-field iframes. At least one. */
  readonly providerFrames: readonly string[];
  /** Origins of a loader script the provider requires, such as its JavaScript SDK. */
  readonly providerScripts?: readonly string[];
  /** The API origin the page calls. */
  readonly api?: string | undefined;
  /** `'sha256-...'` sources for every inline script, including an integrity import map. */
  readonly scriptHashes: readonly string[];
  /** `integrity` values (`sha384-...`) of every first-party script the page loads. At least one. */
  readonly scriptIntegrity: readonly string[];
  readonly reporting: CspReporting;
}

const SELF = "'self'";
const NONE = "'none'";

function assertPaymentOptions(options: PaymentPageOptions): void {
  if (options.providerFrames.length === 0) {
    throw new Error('a payment page needs at least one provider frame origin');
  }
  if (options.scriptIntegrity.length === 0) {
    throw new Error('a payment page needs the integrity of every first-party script');
  }
  assertHashSources(options.scriptHashes);
  assertProductionOrigins({
    api: options.api,
    vendorFrames: options.providerFrames,
    vendorScripts: options.providerScripts ?? [],
  });
}

function unique(values: readonly (string | undefined)[]): string[] {
  return [...new Set(values.filter((value): value is string => value !== undefined))];
}

/** The payment page directives in policy order, before serialization. */
export function paymentPageDirectives(options: PaymentPageOptions): [string, string[]][] {
  assertPaymentOptions(options);
  const integrity = options.scriptIntegrity.map(integritySource);
  return [
    ['default-src', [NONE]],
    [
      'script-src',
      unique([SELF, ...(options.providerScripts ?? []), ...options.scriptHashes, ...integrity]),
    ],
    ['style-src', [SELF]],
    ['img-src', [SELF, 'data:']],
    ['font-src', [SELF]],
    ['connect-src', unique([SELF, options.api])],
    ['frame-src', unique(options.providerFrames)],
    ['worker-src', [SELF]],
    ['manifest-src', [SELF]],
    ['object-src', [NONE]],
    ['base-uri', [NONE]],
    ['form-action', [SELF]],
    ['frame-ancestors', [NONE]],
    ...reportingDirectives(options.reporting),
  ];
}

/** The payment page policy as a header value, ending with `upgrade-insecure-requests`. */
export function paymentPageContentSecurityPolicy(options: PaymentPageOptions): string {
  const parts = paymentPageDirectives(options).map(
    ([name, values]) => `${name} ${values.join(' ')}`,
  );
  return [...parts, 'upgrade-insecure-requests'].join('; ');
}
