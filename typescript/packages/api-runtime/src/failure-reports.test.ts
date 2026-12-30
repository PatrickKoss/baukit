import { TimeLimitError } from '@baukit/async';
import { expect, it, vi } from 'vitest';

import { FailureReports, refusalCause } from './failure-reports.js';
import { OidcError } from './oidc-error.js';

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
  [
    'a fetch without network in Firefox',
    new TypeError('NetworkError when attempting to fetch resource.'),
  ],
  ['a fetch without network in Safari', new TypeError('Load failed')],
  ['a connection that Safari lost', new TypeError('The network connection was lost.')],
  ['an answer that Firefox lost halfway', new TypeError('Error in input stream')],
  ['a browser that knows it is offline', { clerkRuntimeError: true, code: 'clerk_offline' }],
  ['an outage of WorkOS', Object.assign(new Error('x'), { status: 503, isTransient: true })],
  ['no answer in time', new TimeLimitError(45_000)],
  ['a login page of a network', new SyntaxError(`Unexpected token '<', "<html>"`)],
  ['an outage of Clerk', clerkError(503)],
  ['too many requests', clerkError(429)],
  ['a sign-out', clerkError(401, 'signed_out')],
  ['a request that came too late for Clerk', clerkError(408)],
  ['a session that is gone', clerkError(404, 'resource_not_found')],
  ['an outage of the provider', new OidcError('refresh_failed', { status: 503, retryable: true })],
  ['the end of the session', new OidcError('refresh_failed', { status: 401 })],
  ['a request that came too late', new OidcError('refresh_failed', { status: 408 })],
  ['a request that came too early', new OidcError('refresh_failed', { status: 425 })],
  ['a rate limit of the provider', new OidcError('discovery_failed', { status: 429 })],
  ['a code that is used or too old', new OidcError('token_exchange_failed', { status: 400 })],
  ['a redirect without a page', new OidcError('discovery_failed', { status: 304 })],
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
  ['ClerkError api_response_error 401 blocked', clerkError(401, 'blocked')],
  ['OidcError discovery_failed 401', new OidcError('discovery_failed', { status: 401 })],
  ['OidcError token_exchange_failed 401', new OidcError('token_exchange_failed', { status: 401 })],
  ['OidcError issuer_mismatch', new OidcError('issuer_mismatch')],
  ['OidcError discovery_failed 404', new OidcError('discovery_failed', { status: 404 })],
  ['OidcError refresh_failed 403', new OidcError('refresh_failed', { status: 403 })],
  ['OidcError token_exchange_failed 422', new OidcError('token_exchange_failed', { status: 422 })],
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

it.each([
  ['the page of a firewall', new Response(`<html>${TOKEN}</html>`, { status: 403 }), []],
  ['nothing', new Response(null, { status: 404 }), []],
  [
    'JSON',
    new Response(`{"error":"${TOKEN}"}`, { status: 404 }),
    ['OidcError discovery_failed 404'],
  ],
])(
  'tells about a refusal with %s only when the service itself sent it',
  async (_what, answer, names) => {
    const { status } = answer;
    const error = new OidcError('discovery_failed', { status, ...(await refusalCause(answer)) });
    expect(told(error).map(({ name }) => name)).toEqual(names);
    expect(`${String(error)} ${String(error.cause)}`).not.toContain(TOKEN);
  },
);

it.each([
  [400, undefined, ['OidcError token_exchange_failed 400']],
  [400, new SyntaxError(TOKEN), ['OidcError token_exchange_failed 400 not_json']],
  [304, undefined, []],
  [408, undefined, []],
  [429, new SyntaxError(TOKEN), []],
  [503, undefined, []],
])('tells once about a refused request with %i', (status, cause, names) => {
  const reports = new FailureReports();
  const listener = vi.fn<(failure: Error) => void>();
  reports.subscribe(listener);
  const options = cause === undefined ? { status } : { status, cause };
  const error = new OidcError('token_exchange_failed', options);
  reports.reportRefusal(error);
  reports.reportRefusal(error);
  expect(listener.mock.calls.map(([{ name }]) => name)).toEqual(names);
  expect(listener.mock.calls.map(([{ stack }]) => stack).join()).not.toContain(TOKEN);
});

it('waits a limited time for the text of a refusal', async () => {
  vi.useFakeTimers();
  try {
    const refusal = refusalCause({ status: 403, json: () => new Promise(() => undefined) });
    await vi.advanceTimersByTimeAsync(5_000);
    await expect(refusal).resolves.toMatchObject({ cause: { name: 'SyntaxError' } });
  } finally {
    vi.useRealTimers();
  }
});

it('watches work without changing how it ends', async () => {
  const reports = new FailureReports();
  const listener = vi.fn();
  reports.subscribe(listener);
  await expect(reports.watch(Promise.resolve('session'))).resolves.toBe('session');
  expect(listener).not.toHaveBeenCalled();
  const failure = new OidcError('issuer_mismatch');
  await expect(reports.watch(Promise.reject(failure))).rejects.toBe(failure);
  expect(listener).toHaveBeenCalledTimes(1);
});

it('names the place of the failure', () => {
  expect(told(new TypeError('x'))[0]?.stack).toContain('failure-reports.test');
});

function withStack(...lines: readonly string[]): Error {
  return Object.assign(new TypeError('x'), { stack: lines.join('\n') });
}

const SCRIPT = 'https://app.example.test/assets/index-1a.js';

it.each([
  ['Firefox', [`load@${SCRIPT}:1:2345`, `async*refresh/<@${SCRIPT}:1:99`, `@${SCRIPT}:2:1`]],
  ['Safari', [`load@${SCRIPT}:1:2345`, `global code@${SCRIPT}:2:1`]],
])('names the places in the stack of %s', (_browser, frames) => {
  const [report] = told(withStack(...frames, `token ${TOKEN}`, 'person@example.test:1:2'));
  expect(report?.stack?.split('\n').slice(1)).toEqual(frames);
});

it('tells failures at two places of Firefox apart', () => {
  expect(told(withStack(`a@${SCRIPT}:1:1`), withStack(`b@${SCRIPT}:1:9`))).toHaveLength(2);
});

it.each([
  ['    at load (https://app.example.test/', ':1:23)'],
  ['    at https://app.example.test/', ':1:23'],
  ['load@https://app.example.test/', ':1:23'],
  ['    at eval (eval at load (https://app.example.test/', ''],
])('takes the query of a page out of the frame %s', (before, after) => {
  for (const query of [
    `?code=${TOKEN}&state=a:b(c)`,
    `#access_token=${TOKEN}`,
    `?next=/?a#${TOKEN}`,
  ]) {
    const [report] = told(withStack('TypeError: x', `${before}${query}${after}`));
    expect(report?.stack?.split('\n').at(-1)).toBe(`${before}${after}`);
  }
});

it('keeps the private methods in a frame', () => {
  const frame = `    at Client.#refresh (${SCRIPT}:1:23)`;
  expect(told(withStack('TypeError: x', frame))[0]?.stack).toContain(frame);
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
