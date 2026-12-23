// @vitest-environment jsdom
import { cleanup, renderHook, waitFor } from '@testing-library/react';
import { StrictMode } from 'react';
import { afterEach, expect, it, vi } from 'vitest';

import {
  ErasedProfileReports,
  InMemoryScopedPersistenceRegistryStore,
  ScopedPersistenceLifecycle,
} from './index.js';
import { useSessionPersistence, type PersistenceSession } from './react.js';

const TOKEN = { issuer: 'https://issuer.example.test', tokenIssuedAt: 100, tokenId: 'token' };
const ACCOUNT_A = { ...TOKEN, subject: 'account-a' };
const ACCOUNT_B = { ...TOKEN, subject: 'account-b' };
const ERASED_A = { profileId: 'profile-a', account: ACCOUNT_A };
const A = { profileId: 'profile-a', account: ACCOUNT_A, sessionExpiredReason: undefined };
const B = { profileId: 'profile-b', account: ACCOUNT_B, sessionExpiredReason: undefined };

function setUp() {
  const erase = vi.fn((_partition: unknown) => Promise.resolve());
  const otherErasures = new ErasedProfileReports();
  const lifecycle = new ScopedPersistenceLifecycle({
    namespace: 'demo',
    registry: new InMemoryScopedPersistenceRegistryStore(),
    open: () => Promise.resolve({ close: () => Promise.resolve() }),
    erase,
    resetUserScopedState: () => undefined,
  });
  const mount = (initialProps: PersistenceSession) =>
    renderHook(
      (session: PersistenceSession) =>
        useSessionPersistence(lifecycle, { ...session, otherErasures }),
      { initialProps, wrapper: StrictMode },
    );
  return { mount, erase, otherErasures, lifecycle };
}

async function opened(lifecycle: { current(): unknown }, subject: string) {
  await waitFor(() => {
    expect(lifecycle.current()).toMatchObject({ subject });
  });
}

afterEach(cleanup);

it('erases a profile that several requests report once, and leaves the open one alone', async () => {
  const { mount, erase, otherErasures, lifecycle } = setUp();
  const { result, rerender } = mount(A);
  await opened(lifecycle, 'profile-a');
  rerender(B);
  await opened(lifecycle, 'profile-b');
  const open = result.current.state;

  otherErasures.report(ERASED_A);
  otherErasures.report(ERASED_A);
  await lifecycle.listSignedOutPartitions();

  expect(erase).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ subject: 'profile-a' }));
  expect(result.current.state).toBe(open);
});

it('erases a profile that was reported while the app was not mounted', async () => {
  const { mount, erase, otherErasures, lifecycle } = setUp();
  const { unmount } = mount(A);
  await opened(lifecycle, 'profile-a');
  unmount();

  otherErasures.report(ERASED_A);
  mount(B);
  await opened(lifecycle, 'profile-b');
  await lifecycle.listSignedOutPartitions();

  expect(erase).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ subject: 'profile-a' }));
});

it('erases a profile that is reported before React renders its sign-out', async () => {
  const { mount, erase, otherErasures, lifecycle } = setUp();
  const { rerender } = mount(A);
  await opened(lifecycle, 'profile-a');

  otherErasures.report(ERASED_A);
  await lifecycle.listSignedOutPartitions();
  expect(erase).not.toHaveBeenCalled();
  rerender(B);
  await opened(lifecycle, 'profile-b');

  expect(erase).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ subject: 'profile-a' }));
});
