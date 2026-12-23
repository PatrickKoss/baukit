import { describe, expect, it, vi } from 'vitest';

import {
  OAuthSessionCoordinator,
  type OAuthInFlightSession,
  type OAuthSessionResult,
  type OAuthSessionStorage,
} from './oauth-session.js';

const RETURN_URL = 'https://app.test/oauth/callback';
const AUTHORIZATION_URL = 'https://accounts.test/authorize';
const KINDS = ['native', 'popup', 'redirect'] as const;
const DROPPED = { type: 'cancelled', dropped: true };
const OTHER_ACCOUNT = { stateNonce: 'other-account', returnUrl: RETURN_URL, createdAt: 0 };

function deferred<T>() {
  let resolve: (value: T) => void = () => undefined;
  let reject: (error: Error) => void = () => undefined;
  const promise = new Promise<T>((onValue, onError) => {
    resolve = onValue;
    reject = onError;
  });
  return { promise, resolve, reject };
}

function settle(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

function memorySessions() {
  const record: { value: OAuthInFlightSession | null } = { value: null };
  const storage: OAuthSessionStorage = {
    load: () => Promise.resolve(record.value),
    save: (session) => {
      record.value = session;
      return Promise.resolve();
    },
    clear: () => {
      record.value = null;
      return Promise.resolve();
    },
  };
  return { record, storage };
}

function browserFor(kind: (typeof KINDS)[number]) {
  const { record, storage } = memorySessions();
  const signIn = deferred<OAuthSessionResult>();
  const opened = vi.fn();
  const closePopup = vi.fn();
  const open = (url: string) => {
    opened(url);
    return signIn.promise;
  };
  let nonces = 0;
  const coordinator = new OAuthSessionCoordinator({
    storage,
    clock: { now: () => 0, schedule: () => () => undefined },
    timeoutMs: 1_000,
    createStateNonce: () => `nonce-${String((nonces += 1))}`,
    validateReturnUrl: () => true,
    browser: {
      openPlaceholder: () =>
        kind === 'popup' ? { result: signIn.promise, navigate: opened, close: closePopup } : null,
    },
    native: { run: ({ authorizationUrl }) => open(authorizationUrl), cancel: () => undefined },
    redirect: { authorize: ({ authorizationUrl }) => open(authorizationUrl) },
  });
  const start = (createAuthorizationUrl: () => Promise<string>, signal?: AbortSignal) =>
    coordinator.authorize({
      platform: kind === 'native' ? 'native' : 'web',
      returnUrl: RETURN_URL,
      createAuthorizationUrl,
      ...(signal === undefined ? {} : { signal }),
    });
  return { closePopup, opened, record, signIn, start, storage };
}

describe.each(KINDS)('a %s sign-in whose attempt is dropped', (kind) => {
  it('does not start when the attempt was dropped before', async () => {
    const browser = browserFor(kind);
    const createUrl = vi.fn(() => Promise.resolve(AUTHORIZATION_URL));

    await expect(browser.start(createUrl, AbortSignal.abort())).resolves.toEqual(DROPPED);

    expect(createUrl).not.toHaveBeenCalled();
    expect(browser.record.value).toBeNull();
  });

  it('leaves no record when the drop comes while it is saved', async () => {
    const browser = browserFor(kind);
    const save = (session: OAuthInFlightSession) => {
      browser.record.value = session;
      return Promise.resolve();
    };
    const drop = new AbortController();
    browser.storage.save = (session) => {
      drop.abort();
      return save(session);
    };

    await expect(
      browser.start(() => Promise.resolve(AUTHORIZATION_URL), drop.signal),
    ).resolves.toEqual(DROPPED);

    expect(browser.opened).not.toHaveBeenCalled();
    expect(browser.record.value).toBeNull();
  });

  it('ends at once while the authorization URL is prepared', async () => {
    const browser = browserFor(kind);
    const url = deferred<string>();
    const drop = new AbortController();
    const outcome = browser.start(() => url.promise, drop.signal);
    await settle();
    expect(browser.record.value).not.toBeNull();

    drop.abort();
    await expect(outcome).resolves.toEqual(DROPPED);
    url.resolve(AUTHORIZATION_URL);
    await settle();

    expect(browser.opened).not.toHaveBeenCalled();
    expect(browser.record.value).toBeNull();
    expect(browser.closePopup).toHaveBeenCalledTimes(kind === 'popup' ? 1 : 0);
  });

  it('does not open when the drop comes right after the authorization URL', async () => {
    const browser = browserFor(kind);
    const url = deferred<string>();
    const drop = new AbortController();
    const outcome = browser.start(() => url.promise, drop.signal);
    await settle();

    url.resolve(AUTHORIZATION_URL);
    drop.abort();

    await expect(outcome).resolves.toEqual(DROPPED);
    expect(browser.opened).not.toHaveBeenCalled();
    expect(browser.record.value).toBeNull();
  });

  it('is dropped, not failed, when its preparation fails afterwards', async () => {
    const browser = browserFor(kind);
    const drop = new AbortController();

    await expect(
      browser.start(() => {
        drop.abort();
        return Promise.reject(new Error('offline'));
      }, drop.signal),
    ).resolves.toEqual(DROPPED);
    expect(browser.record.value).toBeNull();
  });

  it('is still taken when the drop comes after the window opened', async () => {
    const browser = browserFor(kind);
    const drop = new AbortController();
    const outcome = browser.start(() => Promise.resolve(AUTHORIZATION_URL), drop.signal);
    await settle();
    expect(browser.opened).toHaveBeenCalledWith(AUTHORIZATION_URL);

    drop.abort();
    await settle();
    expect(browser.record.value).not.toBeNull();
    browser.signIn.resolve({ type: 'success', returnUrl: `${RETURN_URL}?state=nonce-1&code=c` });

    await expect(outcome).resolves.toEqual({
      type: 'success',
      callbackParams: { state: 'nonce-1', code: 'c' },
    });
    expect(browser.record.value).toBeNull();
  });
});

describe('the record of another attempt', () => {
  it('stays when it belongs to another account', async () => {
    const browser = browserFor('native');
    const drop = new AbortController();
    const outcome = browser.start(() => new Promise(() => undefined), drop.signal);
    await settle();
    browser.record.value = OTHER_ACCOUNT;

    drop.abort();
    await outcome;

    expect(browser.record.value).toEqual(OTHER_ACCOUNT);
  });

  it('stays when a newer attempt saves it while the dropped one cleans up', async () => {
    const browser = browserFor('redirect');
    const drop = new AbortController();
    const dropped = browser.start(() => new Promise(() => undefined), drop.signal);
    await settle();
    const slowLoad = deferred<OAuthInFlightSession | null>();
    const old = browser.record.value;
    browser.storage.load = () => {
      browser.storage.load = () => Promise.resolve(browser.record.value);
      return slowLoad.promise;
    };

    drop.abort();
    await settle();
    void browser.start(() => new Promise(() => undefined));
    await settle();
    slowLoad.resolve(old);
    await dropped;

    expect(browser.record.value?.stateNonce).toBe('nonce-2');
  });

  it('is cleaned up by the attempt itself when the older one is gone', async () => {
    const browser = browserFor('redirect');
    const first = new AbortController();
    const second = new AbortController();
    const older = browser.start(() => new Promise(() => undefined), first.signal);
    await settle();
    const newer = browser.start(() => new Promise(() => undefined), second.signal);
    await settle();
    first.abort();
    await older;
    expect(browser.record.value?.stateNonce).toBe('nonce-2');
    second.abort();
    await newer;
    expect(browser.record.value).toBeNull();
  });
});

describe.each(KINDS)('a %s sign-in whose preparation fails', (kind) => {
  it.each([false, true])(
    'reports the original error and leaves no record, broken storage %s',
    async (storageIsBroken) => {
      const browser = browserFor(kind);
      const offline = new Error('offline');
      const outcome = browser.start(() => {
        if (storageIsBroken) browser.storage.clear = () => Promise.reject(new Error('locked'));
        return Promise.reject(offline);
      });

      await expect(outcome).rejects.toBe(offline);

      if (!storageIsBroken) expect(browser.record.value).toBeNull();
      expect(browser.closePopup).toHaveBeenCalledTimes(kind === 'popup' ? 1 : 0);
    },
  );
});

it('saves a new record only after the storage deleted the old one', async () => {
  const browser = browserFor('redirect');
  const drop = new AbortController();
  const dropped = browser.start(() => new Promise(() => undefined), drop.signal);
  await settle();
  const deletion = deferred<undefined>();
  browser.storage.clear = async () => {
    await deletion.promise;
    browser.record.value = null;
  };
  drop.abort();
  await settle();

  void browser.start(() => new Promise(() => undefined));
  await settle();
  deletion.resolve(undefined);
  await dropped;
  await settle();

  expect(browser.record.value?.stateNonce).toBe('nonce-2');
});

it('ends a dropped attempt as dropped also when the storage cannot delete its record', async () => {
  const browser = browserFor('native');
  const drop = new AbortController();
  const outcome = browser.start(() => new Promise(() => undefined), drop.signal);
  await settle();
  browser.storage.clear = () => Promise.reject(new Error('locked'));
  drop.abort();
  await expect(outcome).resolves.toEqual(DROPPED);
});
