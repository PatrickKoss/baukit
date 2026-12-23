import { expect, it } from 'vitest';

import { authorizationFailureReason } from './authorization-failure.js';

it.each([
  ['temporarily_unavailable', 'authentication_expired', 'already_signed_in'],
  ['temporarily_unavailable', null, 'other'],
  ['temporarily_unavailable', 'Try again later.', 'other'],
  ['server_error', 'authentication_expired', 'other'],
  ['access_denied', 'authentication_expired', 'access_denied'],
  [undefined, undefined, 'other'],
] as const)('sorts %s with %s as %s', (error, description, reason) => {
  expect(authorizationFailureReason(error, description)).toBe(reason);
});
