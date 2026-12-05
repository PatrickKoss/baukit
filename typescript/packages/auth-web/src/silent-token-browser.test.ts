// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';
import { CALLBACK_MESSAGE, completeSilentTokenCallback } from './index.js';
import { openSilentAuthorizationWindow } from './silent-token-browser.js';

const AUTHORIZATION_URL = new URL('about:blank#authorize');

/** A second browser window. jsdom only follows fragment navigation, hence the URL above. */
function popupWindow(): Window {
  const { contentWindow } = document.body.appendChild(document.createElement('iframe'));
  if (contentWindow === null) throw new Error('jsdom opened no window');
  return contentWindow;
}

function authorizationFrame(): HTMLIFrameElement | null {
  return document.querySelector('iframe[title="Authorization"]');
}

afterEach(() => {
  vi.restoreAllMocks();
  document.body.replaceChildren();
});

it.each([false, true])(
  'checks origin and source for interactive=%s and cleans up listeners',
  async (interactive) => {
    const popup = popupWindow();
    const closePopup = vi.spyOn(popup, 'close');
    const open = vi.spyOn(window, 'open').mockReturnValue(popup);
    const remove = vi.spyOn(window, 'removeEventListener');
    const storage = vi.spyOn(Storage.prototype, 'setItem');
    const authorization = openSilentAuthorizationWindow(window, interactive);
    expect(open).toHaveBeenCalledTimes(interactive ? 1 : 0);
    if (!interactive) expect(authorizationFrame()?.hidden).toBe(true);
    const targetWindow = interactive ? popup : authorizationFrame()?.contentWindow;
    if (!targetWindow) throw new Error('no authorization window');
    const controller = new AbortController();
    let resolved = false;
    const pending = authorization.receive(AUTHORIZATION_URL, controller.signal).then((value) => {
      resolved = true;
      return value;
    });
    const valid = {
      type: 'baukit-silent-token-callback',
      url: `${window.location.origin}/callback?code=one`,
    };
    for (const data of [
      null,
      'bad',
      {},
      { type: 'wrong', url: 'x' },
      { type: valid.type, url: 42 },
    ]) {
      window.dispatchEvent(
        new MessageEvent('message', { origin: window.location.origin, source: targetWindow, data }),
      );
    }
    window.dispatchEvent(
      new MessageEvent('message', {
        origin: 'https://evil.example',
        source: targetWindow,
        data: valid,
      }),
    );
    window.dispatchEvent(
      new MessageEvent('message', { origin: window.location.origin, source: window, data: valid }),
    );
    await Promise.resolve();
    expect(resolved).toBe(false);
    window.dispatchEvent(
      new MessageEvent('message', {
        origin: window.location.origin,
        source: targetWindow,
        data: valid,
      }),
    );
    expect(await pending).toBe(valid.url);
    expect(targetWindow.location.href).toBe(AUTHORIZATION_URL.href);
    expect(remove).toHaveBeenCalledWith('message', expect.any(Function));
    authorization.close();
    expect(authorizationFrame()).toBeNull();
    expect(closePopup).toHaveBeenCalledTimes(interactive ? 1 : 0);
    expect(storage).not.toHaveBeenCalled();
  },
);

it('opens an explicit window synchronously and aborts its message listener', async () => {
  const popup = popupWindow();
  const close = vi.spyOn(popup, 'close');
  const open = vi.spyOn(window, 'open').mockReturnValue(popup);
  const target = openSilentAuthorizationWindow(window, true);
  expect(open).toHaveBeenCalledTimes(1);
  const controller = new AbortController();
  const pending = target.receive(AUTHORIZATION_URL, controller.signal);
  controller.abort(new Error('cancelled'));
  await expect(pending).rejects.toThrow('cancelled');
  target.close();
  expect(close).toHaveBeenCalled();
});

it('exposes the live popup closed state', () => {
  const popup = popupWindow();
  vi.spyOn(window, 'open').mockReturnValue(popup);
  const target = openSilentAuthorizationWindow(window, true);
  expect(target.closed).toBe(false);
  Object.defineProperty(popup, 'closed', { value: true });
  expect(target.closed).toBe(true);
  target.close();
});

it('reports blocked popups and handles pre-aborted authorization without navigating', async () => {
  vi.spyOn(window, 'open').mockReturnValue(null);
  expect(() => openSilentAuthorizationWindow(window, true)).toThrow('popup_blocked');
  const target = openSilentAuthorizationWindow(window, false);
  const frameWindow = authorizationFrame()?.contentWindow;
  const controller = new AbortController();
  controller.abort(new Error('disposed'));
  await expect(target.receive(AUTHORIZATION_URL, controller.signal)).rejects.toThrow('disposed');
  expect(frameWindow?.location.href).toBe('about:blank');
  target.close();
  expect(authorizationFrame()).toBeNull();
});

it('closing a frame rejects a pending receive and removes it', async () => {
  const target = openSilentAuthorizationWindow(window, false);
  const pending = target.receive(new URL('about:blank'), new AbortController().signal);
  target.close();
  await expect(pending).rejects.toMatchObject({ code: 'aborted' });
  expect(authorizationFrame()).toBeNull();
});

it.each(['opener', 'parent'] as const)(
  'posts the callback only to the same-origin %s and strips the query first',
  (recipient) => {
    const postMessage = vi.fn();
    const replaceState = vi.fn();
    const browser = {
      location: {
        href: 'https://app.example/callback?code=secret&state=state',
        pathname: '/callback',
        origin: 'https://app.example',
      },
      history: { replaceState },
      opener: recipient === 'opener' ? { postMessage } : null,
      parent: { postMessage },
      postMessage: vi.fn(),
    };
    expect(completeSilentTokenCallback(browser)).toBe(true);
    expect(CALLBACK_MESSAGE).toBe('baukit-silent-token-callback');
    expect(replaceState).toHaveBeenCalledWith(null, '', '/callback');
    expect(postMessage).toHaveBeenCalledWith(
      { type: CALLBACK_MESSAGE, url: browser.location.href },
      'https://app.example',
    );
    expect(replaceState.mock.invocationCallOrder[0]).toBeLessThan(
      postMessage.mock.invocationCallOrder[0] ?? 0,
    );
  },
);

it('cleans a standalone callback without posting a message', () => {
  const browser = {
    location: window.location,
    history: { replaceState: vi.fn() },
    opener: null,
    parent: { postMessage: vi.fn() },
    postMessage: vi.fn(),
  };
  browser.parent = browser;
  expect(completeSilentTokenCallback(browser)).toBe(false);
  expect(browser.postMessage).not.toHaveBeenCalled();
  expect(browser.history.replaceState).toHaveBeenCalled();
});
