import { expect, it, vi } from 'vitest';

import {
  createApiFetch,
  MockFetch,
  unverifiedTokenAccount,
  type UnauthorizedContext,
} from './index.js';

interface Session {
  readonly token: string | null;
  readonly profile: string | undefined;
}

function jwt(account: string, issuedAt = 1): string {
  const claims = { iss: 'https://issuer.example.test', sub: account, iat: issuedAt };
  return `header.${btoa(JSON.stringify(claims)).replace(/=+$/u, '')}.signature-of-the-token-${String(issuedAt)}`;
}

const A: Session = { token: jwt('a'), profile: 'profile-a' };
const A_UNCONFIRMED: Session = { token: jwt('a'), profile: undefined };
const B: Session = { token: jwt('b'), profile: 'profile-b' };
const SIGNED_OUT: Session = { token: null, profile: undefined };

/** Sends a request in `start`. The server says that its profile is erased once `next` is the session. */
function lateErasure(start: Session, next: Session, onCheck: () => void = () => undefined) {
  let session = start;
  let isAnswered = false;
  const transport = new MockFetch().enqueue(() => {
    session = next;
    isAnswered = true;
    const error = { code: 'profile_erased', message: 'erased', requestId: 'request', details: {} };
    return Response.json({ error }, { status: 401 });
  });
  const hooks = {
    onProfileErased: vi.fn(),
    onOtherProfileErased: vi.fn<(context: UnauthorizedContext) => void | Promise<void>>(),
  };
  const fetch = createApiFetch({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    fetch: transport.fetch,
    tokenProvider: () => {
      if (isAnswered) onCheck();
      return Promise.resolve(session.token);
    },
    sessionSubject: () => session.profile,
    ...hooks,
  });
  return { fetch, hooks };
}

const NAMES_A = { refusedAccount: unverifiedTokenAccount(jwt('a')) };

it.each<[string, Session, Session, object]>([
  ['another account is signed in', A, B, { subject: 'profile-a', ...NAMES_A }],
  ['another account waits for its profile', A, { ...B, profile: undefined }, NAMES_A],
  ['nobody is signed in', A, SIGNED_OUT, { subject: 'profile-a', ...NAMES_A }],
  ['nobody is signed in and no profile was known', A_UNCONFIRMED, SIGNED_OUT, NAMES_A],
  ['its account has a renewed token', A_UNCONFIRMED, { ...A, token: jwt('a', 2) }, NAMES_A],
  ['its account has a new profile', A, { ...A, profile: 'profile-new' }, { subject: 'profile-a' }],
  ['its token was opaque', { ...A, token: 'opaque' }, B, { subject: 'profile-a' }],
])('names the erased profile while %s', async (_when, start, next, named) => {
  const { fetch, hooks } = lateErasure(start, next);

  await expect(fetch('/items')).rejects.toMatchObject({ code: 'profile_erased', status: 401 });

  expect(hooks.onOtherProfileErased).toHaveBeenCalledExactlyOnceWith(
    expect.objectContaining({ ...named, canRetry: false }),
  );
  expect(hooks.onProfileErased).not.toHaveBeenCalled();
});

it('runs no hook when nothing names the erased profile', async () => {
  const { fetch, hooks } = lateErasure({ token: 'opaque', profile: undefined }, B);

  await expect(fetch('/items')).rejects.toMatchObject({ code: 'profile_erased' });

  expect(hooks.onOtherProfileErased).not.toHaveBeenCalled();
  expect(hooks.onProfileErased).not.toHaveBeenCalled();
});

it('runs only the hook that ends the session for the current profile', async () => {
  const { fetch, hooks } = lateErasure(A, A);

  await expect(fetch('/items')).rejects.toMatchObject({ code: 'profile_erased' });

  expect(hooks.onProfileErased).toHaveBeenCalledOnce();
  expect(hooks.onOtherProfileErased).not.toHaveBeenCalled();
});

it.each<[string, Session, number]>([
  ['the profile of a replaced session', { ...A, token: B.token }, 1],
  ['nothing for the current profile', A, 0],
])('after an abort during the check it reports %s', async (_which, next, reports) => {
  const controller = new AbortController();
  const { fetch, hooks } = lateErasure(A, next, () => {
    controller.abort();
  });

  await expect(fetch('/items', { signal: controller.signal })).rejects.toMatchObject({
    name: 'NetworkError',
    aborted: true,
  });

  expect(hooks.onOtherProfileErased).toHaveBeenCalledTimes(reports);
  expect(hooks.onProfileErased).not.toHaveBeenCalled();
});

it('answers the caller as before when the hook rejects', async () => {
  const { fetch, hooks } = lateErasure(A, B);
  hooks.onOtherProfileErased.mockRejectedValue(new Error('disk'));

  await expect(fetch('/items')).rejects.toMatchObject({ code: 'profile_erased', status: 401 });
});
