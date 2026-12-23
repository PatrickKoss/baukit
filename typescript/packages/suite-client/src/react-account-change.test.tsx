// @vitest-environment jsdom
import { act, cleanup } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { createSuiteOAuthStorage } from './index.js';
import { useSuiteAuthorize, useSuiteLinked } from './react.js';
import { AUTHORIZE_QUERY, ORIGIN, preview } from './test-support/fixture.js';
import { renderPage, settled } from './test-support/page.js';

const NOTICED = [
  ['this tab', true],
  ['another tab', false],
] as const;

function writesOfB(sent: readonly string[]): readonly string[] {
  return sent.filter((request) => request.startsWith('b POST'));
}

function authorizePageOfA() {
  let name = 'Ada';
  const signIn = vi.fn(() => Promise.resolve());
  const page = renderPage((signedIn, restoring) =>
    useSuiteAuthorize({
      query: AUTHORIZE_QUERY,
      restoring,
      signedIn,
      auth: {
        signIn,
        signOut: () => Promise.resolve(),
        displayName: () => Promise.resolve(name),
      },
    }),
  );
  page.signInAs('a');
  const signInB = () => {
    name = 'Ben';
    page.signInAs('b');
  };
  return { ...page, signIn, signInB };
}

beforeEach(() => {
  globalThis.sessionStorage.clear();
});
afterEach(cleanup);

describe.each(NOTICED)('useSuiteAuthorize when b signs in from %s', (_where, noticed) => {
  const nameShown = noticed ? 'Ben' : null;

  it('approves nothing while the preview loads', async () => {
    const { mount, server, sent, navigate, signIn, signInB } = authorizePageOfA();
    server.preview = { ...preview, autoApprove: true };
    server.holdNext = 1;
    const { result, rerender } = mount();
    await settled();
    server.preview = preview;
    signInB();
    if (noticed) rerender();
    server.held[0]?.release();
    await settled();
    expect(writesOfB(sent)).toEqual([]);
    expect(navigate).not.toHaveBeenCalled();
    expect(signIn).not.toHaveBeenCalled();
    expect(result.current.displayName).toBe(nameShown);
  });

  it('sends no answer to the question that a saw', async () => {
    const { mount, sent, navigate, signInB } = authorizePageOfA();
    const { result, rerender } = mount();
    await settled();
    expect(result.current.displayName).toBe('Ada');
    const { approve, deny } = result.current;
    signInB();
    if (noticed) rerender();
    await act(approve);
    await act(deny);
    await settled();
    expect(writesOfB(sent)).toEqual([]);
    expect(navigate).not.toHaveBeenCalled();
    expect(result.current.displayName).toBe(nameShown);
    expect(result.current.state.type).toBe(noticed ? 'consent' : 'ended');
  });

  it('does not redirect while the approval runs', async () => {
    const { mount, server, sent, navigate, signInB } = authorizePageOfA();
    const { result, rerender } = mount();
    await settled();
    server.holdNext = 1;
    let approval = Promise.resolve();
    act(() => {
      approval = result.current.approve();
    });
    await settled();
    signInB();
    if (noticed) rerender();
    server.held[0]?.release();
    await act(() => approval);
    await settled();
    expect(writesOfB(sent)).toEqual([]);
    expect(navigate).not.toHaveBeenCalled();
    expect(result.current.displayName).toBe(nameShown);
  });
});

describe.each(NOTICED)('a late refusal for a after b signed in from %s', (_where, noticed) => {
  it.each([
    ['approve', 'POST /suite/authorizations'],
    ['deny', 'POST /suite/authorizations/deny'],
  ] as const)('of %s leaves the page of b as it is', async (answer, request) => {
    const { mount, server, sent, navigate, signInB } = authorizePageOfA();
    const { result, rerender } = mount();
    await settled();
    server.failNext(request, 'suite_peer_unknown');
    server.holdNext = 1;
    let pending = Promise.resolve();
    act(() => {
      pending = result.current[answer]();
    });
    await settled();
    signInB();
    if (noticed) rerender();
    await settled();
    server.held[0]?.release();
    await act(() => pending);
    await settled();
    expect(result.current).toMatchObject(
      noticed
        ? { state: { type: 'consent' }, preview, displayName: 'Ben' }
        : { state: { type: 'ended' }, preview: null, displayName: null },
    );
    expect(writesOfB(sent)).toEqual([]);
    expect(navigate).not.toHaveBeenCalled();
  });
});

describe('useSuiteAuthorize after its page closed', () => {
  it('approves nothing when the preview answers', async () => {
    const { mount, server, sent, runtime } = authorizePageOfA();
    server.preview = { ...preview, autoApprove: true };
    server.holdNext = 1;
    const { unmount } = mount();
    await settled();
    unmount();
    runtime().activate();
    server.held[0]?.release();
    await settled();
    expect(sent).toEqual(['a GET /suite/authorizations/preview']);
  });
});

describe.each(NOTICED)('useSuiteLinked when b signs in from %s', (_where, noticed) => {
  const CALLBACK = `${ORIGIN}/suite/linked?state=uuid-1&request=request&code=code`;
  const COMPLETED_BY_A = 'a POST /suite/links/requests/request/complete';

  function linkedPageOfA() {
    const entries = new Map<string, string>();
    let reading = Promise.resolve();
    const port = {
      get: async (key: string) => {
        await reading;
        return entries.get(key) ?? null;
      },
      set: (key: string, value: string) => Promise.resolve(void entries.set(key, value)),
      delete: (key: string) => Promise.resolve(void entries.delete(key)),
    };
    const onConnectedApps = vi.fn<(token: string | undefined) => void>();
    const page = renderPage(
      (signedIn, restoring) =>
        useSuiteLinked({
          url: CALLBACK,
          restoring,
          signedIn,
          auth: { signIn: () => Promise.resolve() },
          onConnectedApps,
        }),
      false,
      (subject) => createSuiteOAuthStorage(port, { product: 'alpha', subject }),
    );
    page.signInAs('a');
    const holdStorage = () => {
      let release = (): void => undefined;
      reading = new Promise((resolve) => {
        release = resolve;
      });
      return release;
    };
    return { ...page, onConnectedApps, holdStorage };
  }

  it('redeems nothing while the record of a loads', async () => {
    const { mount, sent, runtime, holdStorage, signInAs } = linkedPageOfA();
    void runtime().session.connect('beta');
    await settled();
    const release = holdStorage();
    const { rerender } = mount();
    await settled();
    signInAs('b');
    if (noticed) rerender();
    release();
    await settled();
    expect(writesOfB(sent)).toEqual([]);
    expect(sent).not.toContain(COMPLETED_BY_A);
  });

  it('connects nothing for b while the code of a is redeemed', async () => {
    const { mount, server, sent, runtime, onConnectedApps, signInAs } = linkedPageOfA();
    void runtime().session.connect('beta');
    await settled();
    server.holdNext = 1;
    const { rerender } = mount();
    await settled();
    expect(sent.at(-1)).toBe(COMPLETED_BY_A);
    signInAs('b');
    if (noticed) rerender();
    server.held[0]?.release();
    await settled();
    expect(writesOfB(sent)).toEqual([]);
    expect(onConnectedApps).toHaveBeenCalledTimes(1);
    const { store } = runtime();
    store.receiveNotice(onConnectedApps.mock.calls[0]?.[0] ?? '');
    expect(store.getSnapshot()).toMatchObject({
      notice: null,
      error: noticed ? { code: 'suite_code_invalid' } : null,
    });
  });
});
