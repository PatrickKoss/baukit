// @vitest-environment jsdom
import { act, cleanup } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { useSuiteAuthorize } from './react.js';
import { AUTHORIZE_PATH, AUTHORIZE_QUERY, preview } from './test-support/fixture.js';
import { renderPage, settled } from './test-support/page.js';

beforeEach(() => {
  globalThis.sessionStorage.clear();
});
afterEach(cleanup);

function authorizePage(strict = false) {
  const auth = {
    signIn: vi.fn((_returnPath: string) => Promise.resolve()),
    signOut: vi.fn((_returnPath: string) => Promise.resolve()),
    displayName: vi.fn((): Promise<string | null> => Promise.resolve('Ada')),
  };
  const page = renderPage(
    (signedIn, restoring) =>
      useSuiteAuthorize({ query: AUTHORIZE_QUERY, restoring, signedIn, auth: { ...auth } }),
    strict,
  );
  return { ...page, auth };
}

describe('useSuiteAuthorize', () => {
  it.each([false, true])(
    'signs in once and comes back to the request, strict %s',
    async (strict) => {
      const { mount, auth } = authorizePage(strict);
      const { rerender } = mount();
      await settled();
      rerender();
      await settled();
      expect(auth.signIn.mock.calls).toEqual([[AUTHORIZE_PATH]]);
    },
  );

  it('stops after a sign-in that came back without a session, until the user retries', async () => {
    const { mount, auth } = authorizePage();
    mount();
    await settled();
    cleanup();
    const { result } = mount();
    await settled();
    expect(auth.signIn).toHaveBeenCalledTimes(1);
    expect(result.current.state).toEqual({ type: 'failed', code: 'unauthenticated' });

    act(() => {
      result.current.retry();
    });
    await settled();
    expect(auth.signIn).toHaveBeenCalledTimes(2);
  });

  it('allows the next sign-in for the same request after one succeeded', async () => {
    const { mount, auth, signInAs } = authorizePage();
    mount();
    await settled();
    cleanup();
    signInAs('a');
    mount();
    await settled();
    cleanup();
    signInAs(null);
    mount();
    await settled();
    expect(auth.signIn).toHaveBeenCalledTimes(2);
  });

  it('waits for the session and shows a failed sign-in', async () => {
    const { mount, auth, setRestoring } = authorizePage();
    auth.signIn.mockRejectedValueOnce(Object.assign(new Error(), { code: 'sign_in_cancelled' }));
    setRestoring(true);
    const { result, rerender } = mount();
    await settled();
    expect(auth.signIn).not.toHaveBeenCalled();
    setRestoring(false);
    rerender();
    await settled();
    expect(result.current.state).toEqual({ type: 'failed', code: 'sign_in_cancelled' });
  });

  it('asks for consent without a name when the identity cannot be loaded', async () => {
    const { mount, auth, signInAs, navigate } = authorizePage();
    auth.displayName.mockRejectedValue(new Error('offline'));
    signInAs('a');
    const { result } = mount();
    await settled();
    expect(result.current).toMatchObject({ state: { type: 'consent' }, displayName: null });

    await act(() => result.current.approve());
    expect(navigate.mock.calls).toEqual([['https://beta.example/approved']]);
    expect(result.current.preview).toEqual(preview);
  });

  it('keeps the new account when the answer for the old one arrives', async () => {
    const { mount, auth, server, signInAs, navigate } = authorizePage();
    server.preview = { ...preview, autoApprove: true };
    signInAs('a');
    server.holdNext = 1;
    const { result, rerender } = mount();
    await settled();

    server.preview = preview;
    signInAs('b');
    rerender();
    await settled();
    server.held[0]?.release();
    await settled();

    expect(result.current).toMatchObject({ state: { type: 'consent' }, displayName: 'Ada' });
    expect(auth.signIn).not.toHaveBeenCalled();
    expect(navigate).not.toHaveBeenCalled();
    expect(server.requests).not.toContain('POST /suite/authorizations');
  });

  it('does not redirect the new account with the consent of the old one', async () => {
    const { mount, auth, server, signInAs, navigate } = authorizePage();
    signInAs('a');
    const { result, rerender } = mount();
    await settled();
    server.holdNext = 1;
    let approval = Promise.resolve();
    act(() => {
      approval = result.current.approve();
    });
    expect(result.current).toMatchObject({ state: { type: 'submitting' }, preview });
    await settled();
    signInAs('b');
    rerender();
    server.held[0]?.release();
    await act(() => approval);
    await settled();

    expect(navigate).not.toHaveBeenCalled();
    expect(auth.signIn).not.toHaveBeenCalled();
    expect(result.current.state.type).toBe('consent');
  });

  it('switches the account with one sign-in, then asks the new account', async () => {
    const { mount, auth, server, signInAs } = authorizePage();
    server.preview = { ...preview, hintMismatch: true };
    signInAs('a');
    const { result, rerender } = mount();
    await settled();
    expect(result.current.state.type).toBe('hint_mismatch');

    let finishSignIn = (): void => undefined;
    auth.signIn.mockImplementationOnce(
      () =>
        new Promise<void>((resolve) => {
          finishSignIn = resolve;
        }),
    );
    auth.signOut.mockImplementationOnce(() => {
      signInAs(null);
      return Promise.resolve();
    });
    let switched = Promise.resolve();
    act(() => {
      switched = result.current.switchAccount();
    });
    await settled();
    rerender();
    await settled();
    expect(result.current.switching).toBe(true);
    expect(auth.signOut.mock.calls).toEqual([[AUTHORIZE_PATH]]);
    expect(auth.signIn.mock.calls).toEqual([[AUTHORIZE_PATH]]);

    server.preview = preview;
    signInAs('b');
    finishSignIn();
    rerender();
    await act(() => switched);
    await settled();
    expect(result.current).toMatchObject({ state: { type: 'consent' }, switching: false });
    expect(auth.signIn).toHaveBeenCalledTimes(1);

    signInAs(null);
    rerender();
    await settled();
    expect(result.current.state.type).toBe('login');
    expect(auth.signIn).toHaveBeenCalledTimes(2);
  });

  it('asks for the next request that arrives while the account switches', async () => {
    let query = AUTHORIZE_QUERY;
    const auth = {
      signIn: vi.fn((_returnPath: string) => Promise.resolve()),
      signOut: () => {
        signInAs(null);
        return Promise.resolve();
      },
      displayName: () => Promise.resolve('Ada'),
    };
    const { mount, signInAs } = renderPage((signedIn, restoring) =>
      useSuiteAuthorize({ query, restoring, signedIn, auth }),
    );
    signInAs('a');
    const { result, rerender } = mount();
    await settled();
    await act(() => result.current.switchAccount());
    rerender();
    await settled();
    expect(auth.signIn.mock.calls).toEqual([[AUTHORIZE_PATH]]);

    query = 'client=alpha&state=next&code_challenge=challenge';
    rerender();
    await settled();
    expect(auth.signIn.mock.calls.at(-1)).toEqual([`/suite/authorize?${query}`]);
  });

  it('shows a failed account switch and starts over on retry', async () => {
    const { mount, auth, signInAs } = authorizePage();
    signInAs('a');
    const { result } = mount();
    await settled();
    auth.signOut.mockRejectedValueOnce(new Error('offline'));
    await act(() => result.current.switchAccount());
    expect(result.current).toMatchObject({
      state: { type: 'failed', code: 'suite_unavailable' },
      switching: false,
    });
    expect(auth.signIn).not.toHaveBeenCalled();
    act(() => {
      result.current.retry();
    });
    await settled();
    expect(result.current.state.type).toBe('consent');
  });

  describe('when the server erased the profile', () => {
    /** The 401 handler of the product signs out before the page sees the error. */
    function erasedPage(request: string) {
      const page = authorizePage();
      const { server, signInAs } = page;
      signInAs('a');
      server.onRequest = (received) => {
        if (received === request) signInAs(null);
      };
      server.failNext(request, 'profile_erased');
      return page;
    }

    it('waits for an account switch instead of signing in', async () => {
      const { mount, auth, server, signInAs } = erasedPage('GET /suite/authorizations/preview');
      const { result, rerender } = mount();
      rerender();
      await settled();
      rerender();
      await settled();
      expect(result.current.state).toEqual({ type: 'failed', code: 'profile_erased' });
      expect(auth.signIn).not.toHaveBeenCalled();

      await act(() => result.current.switchAccount());
      expect(auth.signOut).toHaveBeenCalledTimes(1);
      expect(auth.signIn).toHaveBeenCalledTimes(1);

      server.onRequest = () => undefined;
      signInAs('b');
      rerender();
      await settled();
      expect(result.current.state.type).toBe('consent');
      expect(auth.signIn).toHaveBeenCalledTimes(1);
    });

    it('keeps the failure of a consent and signs in on retry', async () => {
      const { mount, auth, navigate } = erasedPage('POST /suite/authorizations');
      const { result, rerender } = mount();
      await settled();
      let approval = Promise.resolve();
      act(() => {
        approval = result.current.approve();
      });
      rerender();
      await act(() => approval);
      rerender();
      await settled();
      expect(result.current.state).toEqual({ type: 'failed', code: 'profile_erased' });
      expect(auth.signIn).not.toHaveBeenCalled();
      expect(navigate).not.toHaveBeenCalled();

      act(() => {
        result.current.retry();
      });
      await settled();
      expect(auth.signIn).toHaveBeenCalledTimes(1);
    });
  });

  it('signs in again when the session ends while the request loads', async () => {
    const { mount, auth, server, signInAs, navigate } = authorizePage();
    server.preview = { ...preview, autoApprove: true };
    signInAs('a');
    server.holdNext = 1;
    const { rerender } = mount();
    await settled();
    signInAs(null);
    rerender();
    server.held[0]?.release();
    await settled();
    expect(auth.signIn.mock.calls).toEqual([[AUTHORIZE_PATH]]);
    expect(navigate).not.toHaveBeenCalled();
  });
});
