import { OidcError } from '@baukit/api-runtime/oidc-error';
import { TimeLimitError } from '@baukit/async';
import { expect, it, vi } from 'vitest';
import { FailureReports } from './failure-reports.js';

const TOKEN = [JSON.stringify({ alg: 'RS256' }), JSON.stringify({ sub: 'user_123' }), 'signature']
  .map(btoa)
  .join('.');

function told(...failures: readonly unknown[]): readonly Error[] {
  const reports = new FailureReports();
  const listener = vi.fn<(failure: Error) => void>();
  reports.subscribe(listener);
  for (const failure of failures) reports.report(failure);
  return listener.mock.calls.map(([failure]) => failure);
}

function clerkError(status: number, code?: string): object {
  return Object.assign(new Error(`person@example.test ${TOKEN}`), {
    name: 'e',
    clerkError: true,
    code: 'api_response_error',
    status,
    errors: code === undefined ? [] : [{ code, message: 'person@example.test' }],
  });
}

const networkErrorOfClerk = new Error(
  'ClerkJS: Network error at "https://clerk.example.test/v1/client" - TypeError: Network request failed. Please try again.',
);

it.each([
  ['a load without an error', undefined],
  ['no network behind the Clerk SDK', networkErrorOfClerk],
  ['the code of the Clerk SDK for no network', { clerkError: true, code: 'network_error' }],
  ['a fetch without network', new TypeError('Failed to fetch')],
  ['no answer in time', new TimeLimitError(45_000)],
  ['a login page of a network', new SyntaxError(`Unexpected token '<', "<html>"`)],
  ['an outage of Clerk', clerkError(503)],
  ['too many requests', clerkError(429)],
  ['a sign-out', clerkError(401, 'signed_out')],
  ['a session that is gone', clerkError(404, 'resource_not_found')],
  ['an outage of the provider', new OidcError('refresh_failed', { status: 503, retryable: true })],
  [
    'a login page in front of the provider',
    new OidcError('invalid_discovery_document', { cause: new SyntaxError('no JSON') }),
  ],
])('stays silent about %s', (_what, failure) => {
  expect(told(failure)).toEqual([]);
});

it.each([
  ['TypeError', new TypeError(`Cannot read ${TOKEN}`)],
  ['ClerkError api_response_error 400 host_invalid', clerkError(400, 'host_invalid')],
  ['OidcError issuer_mismatch', new OidcError('issuer_mismatch')],
  [
    'OidcError invalid_token_response',
    new OidcError('refresh_failed', { cause: new OidcError('invalid_token_response') }),
  ],
  ['string', TOKEN],
])('tells about %s without its message', (name, failure) => {
  const [report] = told(failure);
  expect(report?.name).toBe(name);
  const everything = `${String(report)} ${report?.stack ?? ''} ${JSON.stringify(report)}`;
  expect(everything).not.toContain(TOKEN);
  expect(everything).not.toContain('person@example.test');
});

it('names the place of the failure', () => {
  expect(told(new TypeError('x'))[0]?.stack).toContain('failure-reports.test');
});

it('tells about each distinct failure once', () => {
  const again = () => new TypeError('x');
  expect(told(again(), again(), new RangeError('x'), again()).map(({ name }) => name)).toEqual([
    'TypeError',
    'RangeError',
  ]);
});

it('goes on after a listener that throws, and stops after an unsubscribe', () => {
  const reports = new FailureReports();
  const listener = vi.fn();
  reports.subscribe(() => {
    throw new Error('telemetry');
  });
  const stop = reports.subscribe(listener);
  reports.report(new TypeError('x'));
  expect(listener).toHaveBeenCalledTimes(1);
  stop();
  reports.report(new RangeError('x'));
  expect(listener).toHaveBeenCalledTimes(1);
});
