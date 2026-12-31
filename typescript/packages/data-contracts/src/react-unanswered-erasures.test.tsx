// @vitest-environment jsdom

import { act } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';

import { InMemoryProfileErasureMarkers } from './erasure-marker.js';
import type { PersistenceSession } from './react.js';
import { renderSession, waitUntil } from './test-support/session-persistence.js';

function session(profileId?: string, profileConfirmed?: boolean): PersistenceSession {
  return { profileId, profileConfirmed, sessionExpiredReason: undefined };
}

async function openWithQuestion(profileConfirmed: boolean) {
  const markers = new InMemoryProfileErasureMarkers();
  await markers.mark('profile-a', 'asked');
  const hook = renderSession(session('profile-a', profileConfirmed), markers);
  await waitUntil(() => {
    expect(hook.result.current.state.status).toBe('ready');
  });
  return { ...hook, markers };
}

describe('a deletion that got no answer', () => {
  it('is over when the server names the profile, not when the device remembers it', async () => {
    const { lifecycle, markers, rerender } = await openWithQuestion(false);
    await lifecycle.selectSubject('profile-a');
    await expect(markers.stageOf('profile-a')).resolves.toBe('asked');

    rerender(session('profile-a', true));

    await vi.waitFor(async () => {
      expect(await markers.stageOf('profile-a')).toBeUndefined();
    });
  });

  it('is offered after a sign-out, and the press deletes the data', async () => {
    const { result, rerender, erase, markers } = await openWithQuestion(false);
    expect(result.current.hasUnansweredErasure).toBe(false);

    rerender(session());
    await waitUntil(() => {
      expect(result.current.hasUnansweredErasure).toBe(true);
    });
    expect(erase).not.toHaveBeenCalled();
    await act(() => result.current.deleteUnansweredErasures());

    expect(erase).toHaveBeenCalledOnce();
    expect(result.current.hasUnansweredErasure).toBe(false);
    await expect(markers.stageOf('profile-a')).resolves.toBeUndefined();
  });
});
