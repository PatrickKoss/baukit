// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';

import type { AuthSession } from './auth-session';
import { englishErasureCopy as copy } from './delete-profile-copy';
import { UnansweredErasure } from './unanswered-erasure';

type NoticeSession = Parameters<typeof UnansweredErasure>[0]['session'];

function session(
  deleteUnansweredErasures: () => Promise<void>,
  overrides: Partial<Pick<AuthSession, 'authenticated'>> = {},
): NoticeSession {
  return {
    authenticated: false,
    finishingSignIn: false,
    localData: {
      state: { status: 'signed-out' },
      clear: () => Promise.resolve(),
      erase: () => Promise.resolve(),
      blockIdentityMismatch: () => Promise.resolve(),
      retry: () => undefined,
      hasUnansweredErasure: true,
      deleteUnansweredErasures,
    },
    ...overrides,
  };
}

afterEach(cleanup);

it('deletes the data only after a press, and says so when that failed', async () => {
  const deleteData = vi.fn(() => Promise.reject(new Error('locked')));
  render(<UnansweredErasure session={session(deleteData)} />);
  screen.getByText(copy.unanswered);
  expect(deleteData).not.toHaveBeenCalled();

  fireEvent.click(screen.getByRole('button', { name: copy.deleteFromDevice }));

  await waitFor(() => {
    expect(screen.getByRole('alert').textContent).toBe(copy.deleteFromDeviceFailed);
  });
  expect(deleteData).toHaveBeenCalledOnce();
});

it('is not shown to a signed-in person', () => {
  render(<UnansweredErasure session={session(() => Promise.resolve(), { authenticated: true })} />);
  expect(screen.queryByText(copy.unanswered)).toBeNull();
});
