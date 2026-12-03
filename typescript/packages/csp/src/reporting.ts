/**
 * Where browsers send Content Security Policy violation reports (PCI DSS 4.0.1 requirement
 * 11.6.1). The policy uses `report-uri` only: browsers then post one `application/csp-report`
 * object per violation, also over plain HTTP. With `report-to` they batch reports instead.
 */

/** `endpoint` is a same-origin path or an HTTPS URL. */
export interface CspReporting {
  readonly endpoint: string;
}

const PATH = /^\/[A-Za-z0-9._~/-]*$/u;

function isHttpsUrl(endpoint: string): boolean {
  if (!URL.canParse(endpoint)) {
    return false;
  }
  const url = new URL(endpoint);
  return url.protocol === 'https:' && url.username === '' && url.password === '' && url.hash === '';
}

/** Throws for an endpoint that is neither a path nor HTTPS. */
export function assertReporting(reporting: CspReporting): void {
  if (!PATH.test(reporting.endpoint) && !isHttpsUrl(reporting.endpoint)) {
    throw new Error(`not a same-origin path or HTTPS URL: ${reporting.endpoint}`);
  }
}

/** The `report-uri` directive for a reporting endpoint. */
export function reportingDirectives(reporting: CspReporting): [string, string[]][] {
  assertReporting(reporting);
  return [['report-uri', [reporting.endpoint]]];
}
