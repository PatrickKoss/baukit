// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import { AGENT, FakeApi } from './test-api';

const mocks = vi.hoisted(() => ({
  fetch: vi.fn(),
  signedIn: false,
  signIn: vi.fn(() => Promise.resolve()),
  listItems: vi.fn(() => Promise.resolve([])),
}));
vi.mock('../api', () => ({
  apiFetch: Object.assign((...request: unknown[]): unknown => mocks.fetch(...request), {
    accountBound: true,
  }),
  currentUser: () => Promise.resolve({ id: 'alice', subject: 'alice' }),
  listItems: mocks.listItems,
  telemetry: { captureError: () => Promise.resolve() },
}));
vi.mock('../auth', () => ({
  authClient: {
    providerLabel: 'KEYCLOAK',
    hasSession: () => mocks.signedIn,
    hasCallback: () => false,
    opensRegistration: () => false,
    handleCallback: () => Promise.resolve(false),
    accessToken: () => Promise.resolve(undefined),
    session: () => Promise.resolve({ subject: 'alice' }),
    signIn: mocks.signIn,
    signOut: () => Promise.resolve(true),
    subscribeSessionExpired: () => () => undefined,
  },
}));

import { App } from '../App';

const PATH = '/settings/permissions';

function openApp(address: string) {
  window.history.replaceState(null, '', address);
  return render(
    <QueryClientProvider client={new QueryClient()}>
      <App />
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  mocks.listItems.mockClear();
  mocks.fetch.mockImplementation(new FakeApi().fetch);
});
afterEach(cleanup);

it('returns to the permissions after a sign-in that started there', async () => {
  mocks.signedIn = false;
  const { unmount } = openApp(PATH);
  fireEvent.click(screen.getByRole('button', { name: 'Sign in with KEYCLOAK' }));
  expect(mocks.signIn).toHaveBeenCalledOnce();
  unmount();

  mocks.signedIn = true;
  openApp('/');
  expect(await screen.findByRole('heading', { name: AGENT.label })).toBeTruthy();
  expect(window.location.pathname).toBe(PATH);
});

it.each([
  ['Manage assistants and API tokens', 'Assistants and API tokens'],
  ['Show activity', 'Activity'],
])('opens from the settings with "%s" and closes with Back', async (link, title) => {
  mocks.signedIn = true;
  openApp('/?page=settings');
  fireEvent.click(screen.getByRole('link', { name: link }));
  expect(await screen.findByRole('heading', { level: 1, name: title })).toBeTruthy();
  expect(mocks.listItems).not.toHaveBeenCalled();

  window.history.back();
  await waitFor(() => {
    expect(screen.getByRole('heading', { level: 1, name: 'App settings' })).toBeTruthy();
  });
});
