// @vitest-environment jsdom

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { OidcError, type SessionExpiredEvent } from '@baukit/auth-web';
import type { NavigationProfile } from '@baukit/navigation';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import type { SignInPort } from './sign-in/port';

const mocks = vi.hoisted(() => ({
  currentUser: vi.fn(),
  listItems: vi.fn(() => Promise.resolve([])),
  apiFetch: vi.fn<() => Promise<Response>>(),
  captureError: vi.fn(() => Promise.resolve()),
  identify: vi.fn(),
  subscribeSessionExpired: vi.fn(),
  session: vi.fn(),
  accessToken: vi.fn(() => Promise.resolve(undefined)),
  clearSession: vi.fn(),
  deleteProfile: vi.fn(),
  handleCallback: vi.fn<() => Promise<boolean>>(),
  hasCallback: vi.fn(() => false),
  hasSession: vi.fn(() => true),
  signIn: vi.fn(() => Promise.resolve()),
  signOut: vi.fn<SignInPort['signOut']>(),
  navigation: vi.fn<(profile: NavigationProfile<string>) => void>(),
}));
vi.mock('./api', () => ({
  currentUser: mocks.currentUser,
  listItems: mocks.listItems,
  apiFetch: mocks.apiFetch,
  telemetry: { captureError: mocks.captureError },
}));
vi.mock('./auth', () => ({
  authClient: {
    hasSession: mocks.hasSession,
    handleCallback: mocks.handleCallback,
    hasCallback: mocks.hasCallback,
    opensRegistration: () => false,
    subscribeSessionExpired: mocks.subscribeSessionExpired,
    providerLabel: 'local Keycloak',
    session: mocks.session,
    accessToken: mocks.accessToken,
    clearSession: mocks.clearSession,
    signIn: mocks.signIn,
    signOut: mocks.signOut,
  },
}));
vi.mock('./delete-profile', () => ({
  createDeleteProfileClient: vi.fn(() => Promise.resolve({})),
  deleteProfile: mocks.deleteProfile,
}));
vi.mock('./analytics', () => ({
  analytics: {
    consent: 'denied',
    setConsent: vi.fn(),
    reset: vi.fn(),
    identify: mocks.identify,
    capture: vi.fn(),
  },
}));
vi.mock('./navigation-shell', () => ({
  NavigationShell: ({ profile }: { readonly profile: NavigationProfile<string> }) => {
    mocks.navigation(profile);
    return null;
  },
}));
vi.mock('./accessible-dialog', () => ({ AccessibleDialogExample: () => null }));

import { App } from './App';
import { apiSessionSubject } from './api-session';
import { profileErasureMarker } from './erasure-marker';
import { createAppQueryClient } from './query-client';

let expired: ((event: SessionExpiredEvent) => void) | undefined;
beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  window.history.replaceState(null, '', '/');
  vi.clearAllMocks();
  mocks.session.mockResolvedValue(undefined);
  mocks.apiFetch.mockRejectedValue(new Error('offline'));
  mocks.signOut.mockImplementation(async (options) => {
    await options?.onSignedOut?.();
    return true;
  });
  mocks.handleCallback.mockResolvedValue(false);
  mocks.hasCallback.mockReturnValue(false);
  mocks.hasSession.mockReturnValue(true);
  mocks.subscribeSessionExpired.mockImplementation(
    (listener: (event: SessionExpiredEvent) => void) => {
      expired = listener;
      return () => {
        expired = undefined;
      };
    },
  );
});
afterEach(cleanup);

async function renderProfile(id: string) {
  mocks.currentUser.mockResolvedValue({ id, subject: 'same-oidc-subject' });
  const queryClient = new QueryClient();
  const rendered = render(
    <QueryClientProvider client={queryClient}>
      <App />
    </QueryClientProvider>,
  );
  await waitFor(() => {
    expect(mocks.identify).toHaveBeenCalledWith(id);
  });
  return { ...rendered, queryClient };
}

it('selects the new server profile for the same auth subject on another login', async () => {
  const first = await renderProfile('old-profile');
  first.unmount();
  await renderProfile('new-profile');

  const registry = Object.keys(localStorage).find((key) => key.endsWith(':local-data-registry:v1'));
  const serialized = localStorage.getItem(registry ?? '');
  expect(serialized).toContain('old-profile');
  expect(serialized).toContain('new-profile');
  expect(serialized).not.toContain('same-oidc-subject');
  expect(mocks.listItems).toHaveBeenCalledTimes(2);
});

it('passes the expiry reason through and erases the active profile', async () => {
  const { queryClient } = await renderProfile('erased-profile');
  queryClient.setQueryData(['private'], 'erased content');

  act(() => {
    expired?.({ type: 'session-expired', reason: 'profile_erased' });
  });

  await waitFor(() => {
    const registry = Object.keys(localStorage).find((key) =>
      key.endsWith(':local-data-registry:v1'),
    );
    expect(localStorage.getItem(registry ?? '')).not.toContain('erased-profile');
  });
  expect(queryClient.getQueryData(['private'])).toBeUndefined();
});

it('keeps the data of the account before when the next account turns out to be erased', async () => {
  await renderProfile('alice-profile');
  mocks.currentUser.mockRejectedValue(new Error('profile_erased'));

  await act(async () => {
    expired?.({ type: 'session-expired', reason: 'account_changed' });
    await flush();
  });
  await act(async () => {
    expired?.({ type: 'session-expired', reason: 'profile_erased', erased: {} });
    await flush();
  });

  const registry = Object.keys(localStorage).find((key) => key.endsWith(':local-data-registry:v1'));
  expect(localStorage.getItem(registry ?? '')).toContain('alice-profile');
});

it('closes the old account and loads the new one when another tab signs in as someone else', async () => {
  const { queryClient } = await renderProfile('alice-profile');
  queryClient.setQueryData(['private'], 'content of alice');
  mocks.currentUser.mockResolvedValue({ id: 'bob-profile', subject: 'bob' });

  act(() => {
    expired?.({ type: 'session-expired', reason: 'account_changed' });
    expect(apiSessionSubject()).toBeUndefined();
  });

  await screen.findByText(/Signed in as bob/u);
  await waitFor(() => {
    expect(mocks.identify).toHaveBeenLastCalledWith('bob-profile');
  });
  expect(queryClient.getQueryData(['private'])).toBeUndefined();
  expect(apiSessionSubject()).toBe('bob-profile');
  expect(mocks.clearSession).not.toHaveBeenCalled();
});

function deferred<T>() {
  let resolve: (value: T) => void = () => undefined;
  const promise = new Promise<T>((settle) => {
    resolve = settle;
  });
  return { promise, resolve };
}

async function flush() {
  await new Promise((resolve) => setTimeout(resolve, 0));
}

function renderApp() {
  render(
    <QueryClientProvider client={new QueryClient()}>
      <App />
    </QueryClientProvider>,
  );
}

it('binds no request to a profile that arrives after its session ended', async () => {
  const alice = deferred<{ id: string; subject: string }>();
  const bob = deferred<{ id: string; subject: string }>();
  mocks.currentUser.mockReturnValueOnce(alice.promise).mockReturnValue(bob.promise);
  renderApp();

  await act(async () => {
    expired?.({ type: 'session-expired', reason: 'account_changed' });
    alice.resolve({ id: 'alice-profile', subject: 'alice' });
    await flush();
  });
  expect(apiSessionSubject()).toBeUndefined();

  bob.resolve({ id: 'bob-profile', subject: 'bob' });
  await screen.findByText(/Signed in as bob/u);
  expect(apiSessionSubject()).toBe('bob-profile');
});

it('loads the account that a sign-in on this page brings', async () => {
  const alice = deferred<{ id: string; subject: string }>();
  const callback = deferred<boolean>();
  mocks.handleCallback.mockReturnValue(callback.promise);
  mocks.currentUser
    .mockReturnValueOnce(alice.promise)
    .mockResolvedValue({ id: 'bob-profile', subject: 'bob' });
  renderApp();

  await act(async () => {
    callback.resolve(true);
    await flush();
    alice.resolve({ id: 'alice-profile', subject: 'alice' });
    await flush();
  });

  await screen.findByText(/Signed in as bob/u);
  expect(apiSessionSubject()).toBe('bob-profile');
});

it.each([true, false])(
  'shows that it finishes the sign-in, with an account from before: %s',
  async (hasSession) => {
    const callback = deferred<boolean>();
    mocks.hasSession.mockReturnValue(hasSession);
    mocks.hasCallback.mockReturnValue(true);
    mocks.handleCallback.mockReturnValue(callback.promise);
    mocks.currentUser.mockResolvedValue({ id: 'bob-profile', subject: 'bob' });
    renderApp();

    expect(screen.getByText('Finishing sign-in…').getAttribute('role')).toBe('status');
    expect(screen.queryByText(/Signed in as/u)).toBeNull();
    expect(screen.queryByText(/^Sign in/u)).toBeNull();
    expect(mocks.currentUser).not.toHaveBeenCalled();

    callback.resolve(true);
    await screen.findByText(/Signed in as bob/u);
    expect(screen.queryByText('Finishing sign-in…')).toBeNull();
  },
);

it.each([
  [true, /Signed in as same-oidc-subject/u],
  [false, 'Sign in with local Keycloak'],
])('says that a sign-in stopped, with an account from before: %s', async (hasSession, shown) => {
  mocks.hasSession.mockReturnValue(hasSession);
  mocks.handleCallback.mockRejectedValue(new OidcError('token_exchange_failed'));
  mocks.currentUser.mockResolvedValue({ id: 'alice-profile', subject: 'same-oidc-subject' });
  renderApp();

  expect((await screen.findByRole('alert')).textContent).toBe(
    'Sign-in did not finish. Sign in again.',
  );
  expect(await screen.findByText(shown)).toBeTruthy();
});

function pressSignOut(clicks = 1): Promise<void> {
  const signOut = mocks.navigation.mock.lastCall?.[0].menu?.find(({ id }) => id === 'sign-out');
  return act(async () => {
    for (let click = 0; click < clicks; click += 1) {
      if (signOut !== undefined && 'onSelect' in signOut) signOut.onSelect();
    }
    await flush();
  });
}

it('unbinds the requests before the page leaves at sign-out', async () => {
  await renderProfile('alice-profile');
  expect(apiSessionSubject()).toBe('alice-profile');
  const bound: (string | undefined)[] = [];
  mocks.signOut.mockImplementation(async (options) => {
    bound.push(apiSessionSubject());
    await options?.onSignedOut?.();
    bound.push(apiSessionSubject());
    return true;
  });

  await pressSignOut();

  expect(bound).toEqual(['alice-profile', undefined]);
  expect(screen.queryByText(/Signed in as/u)).toBeNull();
});

it('shows a running sign-out and offers no second one', async () => {
  await renderProfile('alice-profile');
  const server = deferred<undefined>();
  mocks.signOut.mockImplementation(async (options) => {
    await server.promise;
    await options?.onSignedOut?.();
    return true;
  });
  const entry = () => mocks.navigation.mock.lastCall?.[0].menu?.find(({ id }) => id === 'sign-out');

  mocks.signOut.mockClear();
  await pressSignOut(2);
  expect(mocks.signOut).toHaveBeenCalledOnce();
  expect(screen.getByText('Signing out…').getAttribute('role')).toBe('status');
  expect(entry()).toMatchObject({ label: 'Signing out…', disabled: true });
  expect(screen.getByText(/Signed in as/u)).toBeTruthy();

  await act(async () => {
    server.resolve(undefined);
    await flush();
  });
  expect(screen.queryByText('Signing out…')).toBeNull();
  expect(screen.queryByText(/Signed in as/u)).toBeNull();
});

it('lets the next account sign out while the sign-out of the one before still runs', async () => {
  await renderProfile('alice-profile');
  const alice = deferred<boolean>();
  mocks.signOut.mockClear();
  mocks.signOut.mockReturnValueOnce(alice.promise);
  await pressSignOut();
  mocks.currentUser.mockResolvedValue({ id: 'bob-profile', subject: 'bob' });
  act(() => {
    expired?.({ type: 'session-expired', reason: 'account_changed' });
  });
  await screen.findByText(/Signed in as bob/u);
  expect(screen.queryByText('Signing out…')).toBeNull();

  const bob = deferred<boolean>();
  mocks.signOut.mockReturnValueOnce(bob.promise);
  await pressSignOut();
  expect(mocks.signOut).toHaveBeenCalledTimes(2);
  await act(async () => {
    alice.resolve(false);
    await flush();
  });

  expect(screen.getByText('Signing out…')).toBeTruthy();
  expect(screen.getByText(/Signed in as bob/u)).toBeTruthy();
  await act(async () => {
    bob.resolve(true);
    await flush();
  });
  expect(screen.queryByText('Signing out…')).toBeNull();
});

it('stays signed in when the server does not end the session', async () => {
  const { unmount } = await renderProfile('alice-profile');
  mocks.signOut.mockRejectedValueOnce(new OidcError('logout_failed', { retryable: true }));

  await pressSignOut();

  expect(screen.getByText('Could not sign out. You are still signed in.')).toBeTruthy();
  expect(screen.getByText(/Signed in as same-oidc-subject/u)).toBeTruthy();
  expect(apiSessionSubject()).toBe('alice-profile');

  mocks.signOut.mockClear().mockRejectedValueOnce(new Error('offline'));
  await pressSignOut();
  expect(mocks.signOut).toHaveBeenCalledOnce();
  expect(screen.getByText('Could not sign out. You are still signed in.')).toBeTruthy();

  unmount();
  mocks.identify.mockClear();
  await renderProfile('alice-profile');
  expect(screen.getByText(/Signed in as same-oidc-subject/u)).toBeTruthy();

  await pressSignOut();
  expect(screen.queryByText(/Signed in as/u)).toBeNull();
});

it('does not claim an account that another tab cleared during the failed sign-out', async () => {
  await renderProfile('alice-profile');
  const server = deferred<undefined>();
  mocks.signOut.mockImplementationOnce(async () => {
    await server.promise;
    throw new OidcError('logout_failed', { retryable: true });
  });
  await pressSignOut();
  await act(async () => {
    expired?.({ type: 'session-expired', reason: 'signed_out' });
    server.resolve(undefined);
    await flush();
  });

  expect(screen.queryByText(/You are still signed in/u)).toBeNull();
  expect(screen.getByText(/the server did not confirm it/u)).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: 'Sign in with local Keycloak' }));
  await act(flush);
  expect(screen.queryByText(/the server did not confirm it/u)).toBeNull();
});

it.each(['signed_out', 'refresh_rejected', 'profile_erased'] as const)(
  'forgets a failed sign-out when the session ends later with %s',
  async (reason) => {
    await renderProfile('alice-profile');
    mocks.signOut.mockRejectedValueOnce(new OidcError('logout_failed', { retryable: true }));
    await pressSignOut();
    expect(screen.getByText(/You are still signed in/u)).toBeTruthy();

    await act(async () => {
      expired?.({ type: 'session-expired', reason });
      await flush();
    });

    expect(screen.queryByText(/Signed in as/u)).toBeNull();
    expect(screen.queryByText(/the server did not confirm it/u)).toBeNull();
    expect(screen.queryByText(/You are still signed in/u)).toBeNull();
  },
);

it('announces its status in a region that is on the page before the text', async () => {
  await renderProfile('alice-profile');
  const server = deferred<boolean>();
  mocks.signOut.mockReturnValueOnce(server.promise);
  const region = screen.getAllByRole('status').find((element) => element.textContent === '');

  await pressSignOut();

  expect(region?.textContent).toBe('Signing out…');
  await act(async () => {
    server.resolve(true);
    await flush();
  });
});

it('opens the local data again on request after it could not be opened', async () => {
  const read = vi.spyOn(profileErasureMarker, 'isMarked').mockRejectedValue(new Error('locked'));
  mocks.currentUser.mockResolvedValue({ id: 'alice-profile', subject: 'alice' });
  renderApp();
  await screen.findByText('Could not open your local account data.');

  read.mockRestore();
  fireEvent.click(screen.getByRole('button', { name: 'Retry' }));

  await screen.findByText(/Local data: ready/u);
  expect(screen.queryByText('Could not open your local account data.')).toBeNull();
});

it('keeps the account and offers a retry when the session is temporarily unreachable', async () => {
  mocks.session
    .mockRejectedValueOnce(new OidcError('refresh_failed', { retryable: true }))
    .mockResolvedValueOnce({ organization: { id: 'org-1' } });
  await renderProfile('retry-profile');

  const retry = await screen.findByRole('button', { name: 'Retry' });
  expect(screen.getByText(/Signed in as same-oidc-subject/u)).toBeTruthy();
  expect(mocks.clearSession).not.toHaveBeenCalled();
  fireEvent.click(retry);

  await screen.findByText('Organization org-1');
  expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
  expect(mocks.session).toHaveBeenCalledTimes(2);
});

it('keeps the notice while a retry for the same account runs', async () => {
  const outage = new OidcError('refresh_failed', { retryable: true });
  const retried = deferred<undefined>();
  mocks.session.mockRejectedValueOnce(outage).mockReturnValue(retried.promise);
  await renderProfile('retry-profile');

  fireEvent.click(await screen.findByRole('button', { name: 'Retry' }));
  await act(flush);
  expect(mocks.session).toHaveBeenCalledTimes(2);
  expect(screen.getByRole('button', { name: 'Retry' })).toBeTruthy();

  await act(async () => {
    retried.resolve(undefined);
    await flush();
  });
  expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
});

it.each(['session', 'currentUser'] as const)(
  'drops the notice of the account before at once when its %s failed',
  async (failing) => {
    mocks.currentUser.mockResolvedValue({ id: 'alice-profile', subject: 'alice' });
    mocks[failing].mockRejectedValueOnce(new OidcError('refresh_failed', { retryable: true }));
    renderApp();
    await screen.findByRole('button', { name: 'Retry' });
    mocks.session.mockReturnValue(deferred<undefined>().promise);
    mocks.currentUser.mockReturnValue(deferred<undefined>().promise);

    act(() => {
      expired?.({ type: 'session-expired', reason: 'account_changed' });
    });

    expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
  },
);

it('drops the organization of the account before at once', async () => {
  mocks.session.mockResolvedValueOnce({ organization: { id: 'org-alice' } });
  await renderProfile('alice-profile');
  await screen.findByText('Organization org-alice');
  mocks.session.mockReturnValue(deferred<undefined>().promise);

  act(() => {
    expired?.({ type: 'session-expired', reason: 'account_changed' });
  });

  expect(screen.queryByText('Organization org-alice')).toBeNull();
});

it('offers only a retry when the provider is unreachable at the start of the page', async () => {
  const outage = new OidcError('refresh_failed', { retryable: true });
  mocks.handleCallback.mockRejectedValue(outage);
  mocks.session.mockRejectedValueOnce(outage);
  mocks.currentUser.mockRejectedValueOnce(outage);
  renderApp();

  const retry = await screen.findByRole('button', { name: 'Retry' });
  expect(screen.getAllByRole('alert')).toHaveLength(1);
  mocks.currentUser.mockResolvedValue({ id: 'back-profile', subject: 'back-subject' });
  fireEvent.click(retry);

  await screen.findByText(/Signed in as back-subject/u);
  expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
});

it('loads the user again when the first attempt failed', async () => {
  mocks.currentUser.mockRejectedValueOnce(new Error('upstream detail'));
  const queryClient = new QueryClient();
  render(
    <QueryClientProvider client={queryClient}>
      <App />
    </QueryClientProvider>,
  );
  const retry = await screen.findByRole('button', { name: 'Retry' });
  expect(document.body.textContent).not.toContain('upstream detail');
  expect(mocks.captureError).toHaveBeenCalledTimes(1);

  mocks.currentUser.mockResolvedValue({ id: 'late-profile', subject: 'late-subject' });
  fireEvent.click(retry);

  await screen.findByText(/Signed in as late-subject/u);
  expect(screen.queryByText('Could not reach sign-in. You are still signed in.')).toBeNull();
  expect(mocks.currentUser.mock.calls).toEqual([[{}], [{ passNetworkHold: true }]]);
});

it('asks for the items again past the network hold when a person presses the button', async () => {
  mocks.currentUser.mockResolvedValue({ id: 'items-profile', subject: 'items-subject' });
  mocks.listItems.mockClear();
  mocks.listItems.mockRejectedValueOnce(new Error('offline'));
  render(
    <QueryClientProvider client={createAppQueryClient()}>
      <App />
    </QueryClientProvider>,
  );

  fireEvent.click(await screen.findByRole('button', { name: 'Retry' }));

  await waitFor(() => {
    expect(mocks.listItems.mock.calls).toEqual([
      [{ passNetworkHold: false }],
      [{ passNetworkHold: true }],
    ]);
  });
});

it('reports a session failure that retrying cannot fix', async () => {
  mocks.session.mockRejectedValueOnce(new Error('upstream detail'));
  await renderProfile('failed-profile');

  await waitFor(() => {
    expect(document.querySelector('.error')?.textContent).toBeTruthy();
  });
  expect(document.body.textContent).not.toContain('upstream detail');
  expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
});

it('offers sign-in on the public deletion link and returns there after sign-in', async () => {
  mocks.hasSession.mockReturnValue(false);
  window.history.replaceState(null, '', '/?page=delete-profile');
  const signedOut = render(
    <QueryClientProvider client={new QueryClient()}>
      <App />
    </QueryClientProvider>,
  );
  fireEvent.click(screen.getByRole('button', { name: 'Sign in to delete your account' }));
  expect(mocks.signIn).toHaveBeenCalledTimes(1);
  signedOut.unmount();

  window.history.replaceState(null, '', '/');
  mocks.hasSession.mockReturnValue(true);
  await renderProfile('returning-profile');

  await waitFor(() => {
    expect(window.location.search).toBe('?page=delete-profile');
  });
  expect(await screen.findByRole('button', { name: 'Continue to confirmation' })).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Sign in to delete your account' })).toBeNull();
});

it('stays on the home page after a sign-in that did not start at the deletion link', async () => {
  await renderProfile('home-profile');
  expect(window.location.search).toBe('');
  expect(screen.queryByRole('button', { name: 'Continue to confirmation' })).toBeNull();
});

it('keeps the deletion result on screen after erasure signs the user out', async () => {
  mocks.deleteProfile.mockImplementation((options: { onSignedOut: () => void }) => {
    options.onSignedOut();
    return Promise.resolve({
      status: 'erased',
      receipt: { status: 'completed', operationId: 'erase-1' },
      warnings: [],
    });
  });
  window.history.replaceState(null, '', '/?page=delete-profile');
  await renderProfile('deleted-profile');
  const start = await screen.findByRole<HTMLButtonElement>('button', {
    name: 'Continue to confirmation',
  });
  await waitFor(() => {
    expect(start.disabled).toBe(false);
  });
  fireEvent.click(start);
  fireEvent.click(screen.getByRole('button', { name: 'Delete profile and sign-in account' }));

  await screen.findByText(/have been deleted. You are signed out/u);
  expect(screen.getByRole('button', { name: 'Sign in with local Keycloak' })).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Sign in to delete your account' })).toBeNull();
});

it('shows the analytics choice of the account in the settings, without sign out', async () => {
  window.history.replaceState(null, '', '/?page=settings');
  await renderProfile('profile-settings');
  fireEvent.click(screen.getByRole('button', { name: 'Allow' }));

  expect(await screen.findByText('We could not confirm your choice with the server.')).toBeTruthy();
  expect(screen.getByRole('heading', { level: 1, name: 'App settings' })).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Sign out' })).toBeNull();
});

it('shows no analytics choice in the settings until the server answered', async () => {
  window.history.replaceState(null, '', '/?page=settings');
  let answer: (response: Response) => void = () => undefined;
  mocks.apiFetch.mockReturnValue(
    new Promise((resolve) => {
      answer = resolve;
    }),
  );
  await renderProfile('profile-loading-choice');
  expect(screen.getByText('Usage analytics: Loading your choice…')).toBeTruthy();
  expect(screen.queryByText(/You have not chosen yet/u)).toBeNull();

  act(() => {
    answer(
      Response.json({ policyVersion: '1', purposes: ['analytics'], exempt: [], consents: [] }),
    );
  });
  expect(await screen.findByText(/You have not chosen yet/u)).toBeTruthy();
  expect(mocks.listItems).not.toHaveBeenCalled();
});

it('offers a retry in the settings when the account cannot be loaded', async () => {
  window.history.replaceState(null, '', '/?page=settings');
  mocks.currentUser.mockRejectedValueOnce(new Error('upstream detail'));
  render(
    <QueryClientProvider client={new QueryClient()}>
      <App />
    </QueryClientProvider>,
  );
  const retry = await screen.findByRole('button', { name: 'Retry' });
  expect(screen.getByText('We could not confirm your choice with the server.')).toBeTruthy();
  expect(screen.queryByText(/Loading|You have not chosen yet/u)).toBeNull();

  mocks.currentUser.mockResolvedValue({ id: 'late-settings', subject: 'late-subject' });
  mocks.apiFetch.mockResolvedValue(
    Response.json({ policyVersion: '1', purposes: ['analytics'], exempt: [], consents: [] }),
  );
  fireEvent.click(retry);

  expect(await screen.findByText(/You have not chosen yet/u)).toBeTruthy();
  expect(screen.queryByRole('alert')).toBeNull();
});

it('shows a failed sign out on the settings page', async () => {
  window.history.replaceState(null, '', '/?page=settings');
  mocks.signOut.mockRejectedValueOnce(new Error('offline'));
  await renderProfile('profile-sign-out');

  act(() => {
    mocks.navigation.mock.lastCall?.[0].menu?.at(-1)?.onSelect?.();
  });

  expect(await screen.findByText('Could not sign out. You are still signed in.')).toBeTruthy();
});

it('tells the user when the server has not confirmed the analytics choice', async () => {
  await renderProfile('profile-consent');
  fireEvent.click(screen.getByRole('button', { name: 'Allow analytics' }));
  expect(await screen.findByText('We could not confirm your choice with the server.')).toBeTruthy();
});

it('reads the analytics choice again after the server could not be reached', async () => {
  await renderProfile('profile-consent-retry');
  const retry = await screen.findByRole('button', { name: 'Check again' });

  mocks.apiFetch.mockResolvedValue(
    Response.json({ policyVersion: '1', purposes: ['analytics'], exempt: [], consents: [] }),
  );
  fireEvent.click(retry);

  await waitFor(() => {
    expect(screen.queryByRole('button', { name: 'Check again' })).toBeNull();
  });
});
