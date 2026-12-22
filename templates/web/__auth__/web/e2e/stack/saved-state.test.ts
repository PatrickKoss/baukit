import { describe, expect, it } from 'vitest';

import { ACCOUNT_KEY, savedSession, type StorageState } from './saved-state';

const ORIGIN = 'http://localhost:5173';
const COOKIE: StorageState['cookies'][number] = {
  name: 'app-session',
  value: 'opaque-session-id',
  domain: 'localhost',
  path: '/auth/session',
  expires: -1,
  httpOnly: true,
  secure: false,
  sameSite: 'Strict',
};
const HINT = { subject: 'user-1', signedInAt: 1_000 };

function state(localStorage: Record<string, string>, cookies = [COOKIE]): StorageState {
  const entries = Object.entries(localStorage).map(([name, value]) => ({ name, value }));
  return { cookies, origins: [{ origin: ORIGIN, localStorage: entries }] };
}

describe('savedSession', () => {
  it('keeps the session cookie and the parsed account hint and drops everything else', () => {
    const session = savedSession(
      state(
        { [ACCOUNT_KEY]: JSON.stringify({ ...HINT, email: 'a@example.test' }), theme: 'dark' },
        [COOKIE, { ...COOKIE, name: 'analytics', httpOnly: false }],
      ),
    );

    expect(session).toEqual({
      account: HINT,
      storageState: state({ [ACCOUNT_KEY]: JSON.stringify(HINT) }),
    });
  });

  it.each([
    ['cookie', state({ [ACCOUNT_KEY]: JSON.stringify(HINT) }, [])],
    ['account hint', state({ theme: 'dark' })],
    ['readable account hint', state({ [ACCOUNT_KEY]: 'user-1' })],
  ])('has no session without a %s', (_missing, signedOut) => {
    expect(savedSession(signedOut)).toBeUndefined();
  });

  it.each([
    ['a JWT under any key', { cache: 'x eyJhbGciOiJub25lIn0.eyJzdWIiOiIxIn0.c2ln' }],
    ['an issued opaque token', { cache: 'Bearer issued-token' }],
    ['a token inside the hint', { [ACCOUNT_KEY]: '{"subject":"issued-token","signedInAt":1}' }],
  ])('refuses %s', (_case, localStorage) => {
    expect(() => savedSession(state(localStorage), ['issued-token'])).toThrow('leaked a token');
  });

  it('refuses a token in the session cookie', () => {
    const leaking = state({ [ACCOUNT_KEY]: JSON.stringify(HINT) }, [
      { ...COOKIE, value: 'issued-token' },
    ]);

    expect(() => savedSession(leaking, ['issued-token'])).toThrow('leaked a token');
  });
});
