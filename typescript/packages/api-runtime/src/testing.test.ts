import { afterEach, expect, it, vi } from 'vitest';

import {
  unverifiedDisplayIdentityHintsFromJwt,
  unverifiedTokenAccount,
  withoutTokenCredential,
} from './index.js';
import { fakeAccessToken } from './testing.js';

afterEach(() => {
  vi.useRealTimers();
});

it('names the account of the claims', () => {
  const token = fakeAccessToken({ sub: 'account-a', iss: 'https://sso.example', iat: 1_000 });
  expect(unverifiedTokenAccount(token)).toMatchObject({
    issuer: 'https://sso.example',
    subject: 'account-a',
    tokenIssuedAt: 1_000,
  });
});

it('is issued now by an example issuer without more claims', () => {
  vi.useFakeTimers({ now: 5_000_500 });
  expect(unverifiedTokenAccount(fakeAccessToken({ sub: 'account-a' }))).toMatchObject({
    issuer: 'https://id.example.test',
    tokenIssuedAt: 5_000,
  });
});

it('has the length of a signed token and only characters of a JWT', () => {
  const [header, payload, signature] = fakeAccessToken({ sub: 'jose|é?>~' }).split('.');
  expect(header).toMatch(/^eyJ/u);
  expect(payload).toMatch(/^[\w-]+$/u);
  expect(signature).toMatch(/^[\w-]{342}$/u);
});

it('gives two tokens of one account in the same second other IDs', () => {
  const tokenId = (sid: string) =>
    unverifiedTokenAccount(fakeAccessToken({ sub: 'account-a', iat: 1_000, sid }))?.tokenId;
  expect(tokenId('session-1')).not.toBe(tokenId('session-2'));
  expect(tokenId('session-1')).toBe(tokenId('session-1'));
});

it('carries claims of its own', () => {
  const token = fakeAccessToken({ sub: 'account-a', name: 'Zoë Example' });
  const hints = unverifiedDisplayIdentityHintsFromJwt(token, { displayName: '-', initials: '-' });
  expect(hints).toEqual({ displayName: 'Zoë Example', initials: 'ZE' });
});

it.each(['iss', 'sub', 'iat'])('names no account without %s', (claim) => {
  const token = fakeAccessToken({ sub: 'account-a', [claim]: undefined });
  expect(unverifiedTokenAccount(token)).toBeUndefined();
  expect(withoutTokenCredential(token)).toBeDefined();
});
