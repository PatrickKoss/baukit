import { ApiError } from '@baukit/api-runtime';
import { ProfileErasureKeyCleanupError } from '@baukit/api-runtime/erasure';
import { OidcError } from '@baukit/auth-native';

import { SessionUnconfirmedError, SignInStoppedError } from './sign-in/port';

const envelope = { code: 'conflict', message: 'taken', requestId: 'request', details: {} };

it.each([
  [OidcError, () => new OidcError('refresh_failed')],
  [ApiError, () => new ApiError({ error: envelope }, 409)],
  [
    ProfileErasureKeyCleanupError,
    () =>
      new ProfileErasureKeyCleanupError(
        { operationId: 'operation', status: 'completed', completedAt: '2026-12-25T12:00:00Z' },
        new Error('disk full'),
      ),
  ],
  [SignInStoppedError, () => new SignInStoppedError()],
  [SessionUnconfirmedError, () => new SessionUnconfirmedError()],
])('recognises a thrown %p with instanceof', async (ErrorClass, create) => {
  const thrown: unknown = await Promise.resolve()
    .then(() => {
      throw create();
    })
    .catch((cause: unknown) => cause);
  expect(thrown instanceof ErrorClass).toBe(true);
});
