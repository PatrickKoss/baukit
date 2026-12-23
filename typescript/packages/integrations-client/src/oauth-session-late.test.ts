import { describe, expect, it, vi } from 'vitest';

import {
  OAuthSessionCoordinator,
  type OAuthInFlightSession,
  type OAuthSessionResult,
  type OAuthSessionStorage,
} from './oauth-session.js';

const RETURN_URL = 'https://app.test/oauth/callback';
const AUTHORIZATION_URL = 'https://accounts.test/authorize';
/** A sign-in that the user leaves open. */
const openSignIn = () => new Promise<OAuthSessionResult>(() => undefined);

function settle(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

class MemorySessions implements OAuthSessionStorage {
  value: OAuthInFlightSession | null = null;
  load = () => Promise.resolve(this.value);
  save = (session: OAuthInFlightSession) => {
    this.value = session;
    return Promise.resolve();
  };
  clear = () => {
    this.value = null;
    return Promise.resolve();
  };
}

function attempts(storage: OAuthSessionStorage) {
  const native = { run: vi.fn(openSignIn), cancel: vi.fn() };
  const navigate = vi.fn();
  const redirect = { authorize: vi.fn(openSignIn) };
  const popup = { result: openSignIn(), navigate, close: vi.fn() };
  const openPlaceholder = vi.fn<() => typeof popup | null>(() => popup);
  let endTime: () => void = () => undefined;
  let nonces = 0;
  const coordinator = new OAuthSessionCoordinator({
    storage,
    clock: {
      now: () => 0,
      schedule: (callback) => {
        endTime = callback;
        return () => undefined;
      },
    },
    timeoutMs: 1_000,
    createStateNonce: () => `nonce-${String((nonces += 1))}`,
    validateReturnUrl: () => true,
    browser: { openPlaceholder },
    native,
    redirect,
  });
  const start = (platform: 'web' | 'native', authorizationUrl: Promise<string>) =>
    coordinator.authorize({
      platform,
      returnUrl: RETURN_URL,
      createAuthorizationUrl: () => authorizationUrl,
    });
  return {
    start,
    native,
    navigate,
    openPlaceholder,
    redirect,
    timeOut: () => {
      endTime();
    },
  };
}

describe('an authorization that timed out', () => {
  it.each(['native', 'popup', 'redirect'] as const)(
    'opens no %s sign-in when its URL arrives late',
    async (kind) => {
      const fixture = attempts(new MemorySessions());
      if (kind === 'redirect') fixture.openPlaceholder.mockReturnValue(null);
      let arrive: (url: string) => void = () => undefined;
      const late = new Promise<string>((resolve) => {
        arrive = resolve;
      });
      const outcome = fixture.start(kind === 'native' ? 'native' : 'web', late);
      await settle();
      fixture.timeOut();
      await expect(outcome).resolves.toEqual({ type: 'timed_out' });

      arrive(AUTHORIZATION_URL);
      await settle();

      expect(fixture.native.run).not.toHaveBeenCalled();
      expect(fixture.navigate).not.toHaveBeenCalled();
      expect(fixture.redirect.authorize).not.toHaveBeenCalled();
    },
  );

  it('leaves no session behind when the storage saves it late', async () => {
    const storage = new MemorySessions();
    const { save } = storage;
    let finishSave: () => void = () => undefined;
    storage.save = (session) =>
      new Promise((resolve) => {
        finishSave = () => {
          resolve(save(session));
        };
      });
    const fixture = attempts(storage);
    const outcome = fixture.start('native', Promise.resolve(AUTHORIZATION_URL));
    await settle();
    fixture.timeOut();
    await outcome;

    finishSave();
    await settle();

    expect(storage.value).toBeNull();
  });

  it('does not replace the session of the next attempt', async () => {
    const storage = new MemorySessions();
    const { load } = storage;
    let finishLoad: () => void = () => undefined;
    storage.load = () => {
      storage.load = load;
      return new Promise((resolve) => {
        finishLoad = () => {
          resolve(null);
        };
      });
    };
    const fixture = attempts(storage);
    const first = fixture.start('native', Promise.resolve(AUTHORIZATION_URL));
    await settle();
    fixture.timeOut();
    await first;
    void fixture.start('native', new Promise(() => undefined));
    await settle();

    finishLoad();
    await settle();

    expect(storage.value?.stateNonce).toBe('nonce-2');
  });
});
