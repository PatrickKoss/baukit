import { describe, expect, it } from 'vitest';

import { isClerkSessionRefusal, isClerkSignedOutError } from './clerk-refusal.js';

const refusal = (status: number, ...codes: string[]) => ({
  clerkError: true,
  status,
  errors: codes.map((code) => ({ code })),
});

describe.each([
  { name: 'isClerkSignedOutError', check: isClerkSignedOutError },
  { name: 'isClerkSessionRefusal', check: isClerkSessionRefusal },
])('$name', ({ check }) => {
  it.each(['authentication_invalid', 'client_not_found', 'signed_out'])(
    'is true for a 401 of Clerk with %s, also after another code',
    (code) => {
      expect(check(refusal(401, code))).toBe(true);
      expect(check(refusal(401, 'session_reverification_required', code))).toBe(true);
    },
  );

  it.each([
    ['another code', refusal(401, 'session_reverification_required')],
    ['a 401 without codes', refusal(401)],
    ['a 403 with a signed-out code', refusal(403, 'signed_out')],
    ['a 401 that Clerk did not send', { ...refusal(401, 'signed_out'), clerkError: false }],
    ['a 401 of something in front of Clerk', { status: 401, errors: [{ code: 'signed_out' }] }],
    ['a 401 whose errors are no list', { clerkError: true, status: 401, errors: 'signed_out' }],
    [
      'entries that are no objects',
      { clerkError: true, status: 401, errors: [null, 'signed_out'] },
    ],
    ['no object', 'signed_out'],
    ['nothing', undefined],
  ])('is false for %s', (_case, cause) => {
    expect(check(cause)).toBe(false);
  });
});

describe('a session that Clerk no longer has', () => {
  const gone = refusal(404, 'resource_not_found');

  it('refuses a token request and is no proof of a sign-out elsewhere', () => {
    expect(isClerkSessionRefusal(gone)).toBe(true);
    expect(isClerkSignedOutError(gone)).toBe(false);
  });

  it.each([
    ['another code', refusal(404, 'signed_out')],
    ['another status', refusal(401, 'resource_not_found')],
    ['a 404 that Clerk did not send', { status: 404, errors: [{ code: 'resource_not_found' }] }],
  ])('needs the 404 of Clerk with its code, not %s', (_case, cause) => {
    expect(isClerkSessionRefusal(cause)).toBe(false);
  });
});
