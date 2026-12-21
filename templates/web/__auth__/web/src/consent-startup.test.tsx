// @vitest-environment jsdom

import { QueryClient } from '@tanstack/react-query';
import { act, cleanup, renderHook, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';

const PROFILE = '5b0c1c1e-0000-4000-8000-00000000000a';
const mocks = vi.hoisted(() => ({
  apiFetch: vi.fn<(input: unknown, init?: RequestInit) => Promise<Response>>(),
  currentUser: vi.fn(),
  handleCallback: vi.fn(() => Promise.resolve(false)),
  hasSession: vi.fn(() => true),
}));
vi.mock('./api', () => ({
  apiFetch: mocks.apiFetch,
  currentUser: mocks.currentUser,
  telemetry: { captureError: vi.fn() },
}));
vi.mock('./auth', () => ({
  authClient: {
    hasCallback: () => false,
    handleCallback: mocks.handleCallback,
    hasSession: mocks.hasSession,
    session: () => Promise.resolve(undefined),
    accessToken: () => Promise.resolve(undefined),
    subscribeSessionExpired: () => () => undefined,
  },
}));

import { analytics } from './analytics';
import { useAuthSession } from './auth-session';
import { useConsent } from './consent';

afterEach(cleanup);

function renderSession() {
  const queryClient = new QueryClient();
  return renderHook(() => {
    const session = useAuthSession(queryClient);
    return useConsent(session.authenticated, session.user?.id);
  });
}

it('keeps a refusal when the session loads after the first render', async () => {
  let decision = 'granted';
  mocks.apiFetch.mockImplementation((_input, init) => {
    if (init?.method === 'PUT') decision = 'withdrawn';
    const consents = [{ purpose: 'analytics', decision, policyVersion: '1', source: 'user' }];
    const state = { policyVersion: '1', purposes: ['analytics'], exempt: [], consents };
    return Promise.resolve(Response.json(init?.method === 'PUT' ? consents : state));
  });
  const setConsent = vi.spyOn(analytics, 'setConsent');
  mocks.currentUser.mockReturnValue(new Promise(() => undefined));
  const beforeReload = renderSession();
  act(() => {
    beforeReload.result.current.choose('denied');
  });
  beforeReload.unmount();

  let finishLoading: (handled: boolean) => void = () => undefined;
  mocks.hasSession.mockReturnValue(false);
  mocks.handleCallback.mockReturnValue(
    new Promise((resolve) => {
      finishLoading = resolve;
    }),
  );
  mocks.currentUser.mockResolvedValue({ id: PROFILE, subject: 'subject' });
  const { result } = renderSession();
  expect(result.current.consent).toBe('denied');
  mocks.hasSession.mockReturnValue(true);
  act(() => {
    finishLoading(true);
  });

  await waitFor(() => {
    expect(decision).toBe('withdrawn');
  });
  expect(result.current.consent).toBe('denied');
  expect(setConsent).not.toHaveBeenCalledWith('granted');
});
