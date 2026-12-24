import { describe, expect, it, vi } from 'vitest';

import {
  createApiFetch,
  unverifiedSignInSessionFromJwt,
  unverifiedTokenAccount,
  withoutTokenCredential,
} from './index.js';

const SIGNATURE = 'abcdefghijklmnopqrstuvwxyz';
const CLAIMS = { iss: 'https://issuer.example.test', sub: 'account-a', iat: 100 };
const ACCOUNT = {
  issuer: CLAIMS.iss,
  subject: CLAIMS.sub,
  tokenIssuedAt: CLAIMS.iat,
  tokenId: 'klmnopqrstuvwxyz',
};

function jwt(claims: object, signature = SIGNATURE): string {
  const bytes = new TextEncoder().encode(JSON.stringify(claims));
  return `header.${btoa(String.fromCharCode(...bytes)).replace(/=+$/u, '')}.${signature}`;
}

describe('unverifiedTokenAccount', () => {
  it('reads who the token names, when it was issued and which token and session it is', () => {
    expect(unverifiedTokenAccount(jwt(CLAIMS))).toEqual(ACCOUNT);
    expect(unverifiedTokenAccount(jwt({ ...CLAIMS, sid: `sess_${SIGNATURE}` }))).toEqual({
      ...ACCOUNT,
      sessionId: 'klmnopqrstuvwxyz',
    });
  });

  it.each([
    ['an opaque token', 'opaque'],
    ['no issuer', jwt({ ...CLAIMS, iss: undefined })],
    ['an empty issuer', jwt({ ...CLAIMS, iss: ' ' })],
    ['no subject', jwt({ ...CLAIMS, sub: undefined })],
    ['an empty subject', jwt({ ...CLAIMS, sub: '' })],
    ['no issue time', jwt({ ...CLAIMS, iat: undefined })],
    ['an issue time that is text', jwt({ ...CLAIMS, iat: '100' })],
    ['an issue time with a fraction', jwt({ ...CLAIMS, iat: 100.5 })],
    ['no signature', jwt(CLAIMS, '')],
  ])('knows no account for %s', (_name, token) => {
    expect(unverifiedTokenAccount(token)).toBeUndefined();
  });
});

describe('the refused account in the 401 hooks', () => {
  async function erasedWith(token: string | null) {
    const onProfileErased = vi.fn();
    const fetch = createApiFetch({
      baseUrl: 'https://api.example.test',
      environment: 'test',
      tokenProvider: () => Promise.resolve(token),
      onProfileErased,
      sessionSubject: () => 'profile-a',
      fetch: () =>
        Promise.resolve(
          Response.json(
            {
              error: {
                code: 'profile_erased',
                message: 'erased',
                requestId: 'request',
                details: {},
              },
            },
            { status: 401 },
          ),
        ),
    });
    await expect(fetch('/me')).rejects.toMatchObject({ code: 'profile_erased' });
    return onProfileErased;
  }

  it('is the one of the token that was sent', async () => {
    expect(await erasedWith(jwt(CLAIMS))).toHaveBeenCalledExactlyOnceWith(
      expect.objectContaining({ refusedAccount: ACCOUNT }),
    );
  });

  it.each(['opaque', null])('is unset for the token %s', async (token) => {
    const hook = await erasedWith(token);

    expect(hook).toHaveBeenCalledOnce();
    expect(hook.mock.calls[0]?.[0]).not.toHaveProperty('refusedAccount');
  });
});

describe('withoutTokenCredential', () => {
  const token = jwt({
    ...CLAIMS,
    exp: 160,
    sid: `sess_${SIGNATURE}`,
    o: { id: 'org_1', slg: 'm\u00fcnchen' },
    email: 'person@example.test',
  });

  it('names the same account and organization', () => {
    const saved = withoutTokenCredential(token) ?? '';
    expect(unverifiedTokenAccount(saved)).toEqual({ ...ACCOUNT, sessionId: ACCOUNT.tokenId });
    const session = unverifiedSignInSessionFromJwt(saved);
    expect(session?.organization).toMatchObject({ id: 'org_1', slug: 'm\u00fcnchen' });
    expect(session).toEqual(unverifiedSignInSessionFromJwt(token));
  });

  it('keeps neither the signature nor other claims', () => {
    const [header, payload, signature] = (withoutTokenCredential(token) ?? '').split('.');
    expect(atob(header ?? '')).toBe('{"alg":"none"}');
    expect(atob(payload ?? '')).not.toContain('person@example.test');
    expect(signature).toBe(ACCOUNT.tokenId);
  });

  it('knows nothing about an opaque token', () => {
    expect(withoutTokenCredential('opaque')).toBeUndefined();
  });
});
