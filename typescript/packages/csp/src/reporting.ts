/**
 * Where browsers send Content Security Policy violation reports (PCI DSS 4.0.1 requirement
 * 11.6.1). The policy names the endpoint twice: `report-uri` for browsers without the Reporting
 * API, and `report-to` with a `Reporting-Endpoints` header for the rest.
 */

/** `endpoint` is a same-origin path or an HTTPS URL; `group` names it in `Reporting-Endpoints`. */
export interface CspReporting {
  readonly endpoint: string;
  readonly group: string;
}

export const REPORTING_ENDPOINTS_HEADER = 'Reporting-Endpoints';

const GROUP = /^[a-z][a-z0-9-]*$/u;
const PATH = /^\/[A-Za-z0-9._~/-]*$/u;

function isHttpsUrl(endpoint: string): boolean {
  if (!URL.canParse(endpoint)) {
    return false;
  }
  const url = new URL(endpoint);
  return url.protocol === 'https:' && url.username === '' && url.password === '' && url.hash === '';
}

/** Throws for a group that is not a token or an endpoint that is neither a path nor HTTPS. */
export function assertReporting(reporting: CspReporting): void {
  if (!GROUP.test(reporting.group)) {
    throw new Error(`not a reporting group name: ${reporting.group}`);
  }
  if (!PATH.test(reporting.endpoint) && !isHttpsUrl(reporting.endpoint)) {
    throw new Error(`not a same-origin path or HTTPS URL: ${reporting.endpoint}`);
  }
}

/** The `report-uri` and `report-to` directives for a reporting endpoint. */
export function reportingDirectives(reporting: CspReporting): [string, string[]][] {
  assertReporting(reporting);
  return [
    ['report-uri', [reporting.endpoint]],
    ['report-to', [reporting.group]],
  ];
}

/** The `Reporting-Endpoints` header value that defines the `report-to` group. */
export function reportingEndpoints(reporting: CspReporting): string {
  assertReporting(reporting);
  return `${reporting.group}="${reporting.endpoint}"`;
}
