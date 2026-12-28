import { expect, it, vi } from 'vitest';

import { OidcError, safeAuthErrorMessage } from './oidc-error.js';

async function otherCopy(): Promise<typeof import('./oidc-error.js')> {
  vi.resetModules();
  return import('./oidc-error.js');
}

it('recognises the error of another installed copy', async () => {
  const copy = await otherCopy();
  const error: unknown = new copy.OidcError('logout_failed', { retryable: true });

  expect(copy.OidcError).not.toBe(OidcError);
  expect(error instanceof OidcError).toBe(true);
  expect(safeAuthErrorMessage(error)).toBe('Sign-out failed.');
});

it.each([
  null,
  undefined,
  'OidcError',
  new Error('token=secret'),
  Object.assign(new Error('token=secret'), { code: 'refresh_failed', retryable: true }),
  Object.assign(new Error('token=secret'), { name: 'OidcError' }),
])('takes %j for another failure', (cause) => {
  expect(cause instanceof OidcError).toBe(false);
  expect(safeAuthErrorMessage(cause)).toBe('OIDC login failed.');
});

it('never shows the text of a code that it does not know', () => {
  const newer = Object.assign(new Error('token=secret'), {
    name: 'OidcError',
    code: 'toString',
    retryable: false,
  });
  expect(safeAuthErrorMessage(newer)).toBe('OIDC login failed.');
});

it('accepts an instance before its constructor has set the fields', () => {
  expect(Object.create(OidcError.prototype) instanceof OidcError).toBe(true);
});
