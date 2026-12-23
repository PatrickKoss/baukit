// @vitest-environment jsdom
import type { OAuthSessionResult } from '@baukit/integrations-client';
import { act, cleanup, renderHook } from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';

import { SuiteRuntimeProvider, useConnectedApps } from './react.js';
import {
  FakeSuiteServer,
  memoryOAuthStorage,
  ORIGIN,
  runtimeFixture,
} from './test-support/fixture.js';
import { renderPage, settled } from './test-support/page.js';

afterEach(cleanup);

describe('a connect that is still prepared', () => {
  it.each([false, true])('is dropped when the screen unmounts, strict %s', async (strict) => {
    const { mount, navigate, runtime, server, signInAs, storage } = renderPage(
      () => useConnectedApps(),
      strict,
    );
    signInAs('a');
    const { result, unmount } = mount();
    await settled();
    server.holdNext = 1;
    act(() => void result.current.connect('beta'));
    await settled();
    expect(storage.current()).not.toBeNull();

    unmount();
    server.held[0]?.release();
    await settled();

    expect(navigate).not.toHaveBeenCalled();
    expect(storage.current()).toBeNull();
    expect(runtime().store.getSnapshot()).toMatchObject({ busyPeer: null, notice: null });
  });

  it('still opens the other app while the screen is shown', async () => {
    const { mount, navigate, signInAs } = renderPage(() => useConnectedApps(), true);
    signInAs('a');
    const { result } = mount();
    await settled();
    act(() => void result.current.connect('beta'));
    await settled();
    expect(navigate).toHaveBeenCalledTimes(1);
  });
});

describe('a mounted screen that loses the focus', () => {
  function tabScreen() {
    const server = new FakeSuiteServer();
    const storage = memoryOAuthStorage();
    let onOpen: () => void = () => undefined;
    let close: (result: OAuthSessionResult) => void = () => undefined;
    const run = vi.fn(() => {
      onOpen();
      return new Promise<OAuthSessionResult>((resolve) => {
        close = resolve;
      });
    });
    const runtime = runtimeFixture(server, {
      platform: 'native',
      storage,
      native: { run, cancel: () => undefined },
    });
    const screen = renderHook(({ focused }) => useConnectedApps({ focused }), {
      initialProps: { focused: true },
      wrapper: ({ children }: { readonly children: ReactNode }) => (
        <SuiteRuntimeProvider runtime={runtime}>{children}</SuiteRuntimeProvider>
      ),
    });
    return {
      ...screen,
      run,
      server,
      storage,
      blurOnOpen: () => {
        onOpen = () => {
          screen.rerender({ focused: false });
        };
      },
      succeed: () => {
        close({
          type: 'success',
          returnUrl: `${ORIGIN}/linked?state=uuid-1&request=request&code=code`,
        });
      },
    };
  }

  it('drops the connect, shows no message and connects again after it returns', async () => {
    const { rerender, result, run, server, storage } = tabScreen();
    await settled();
    server.holdNext = 1;
    act(() => void result.current.connect('beta'));
    await settled();

    rerender({ focused: false });
    server.held[0]?.release();
    await settled();
    expect(run).not.toHaveBeenCalled();
    expect(storage.current()).toBeNull();
    expect(result.current).toMatchObject({ busyPeer: null, notice: null, error: null });

    rerender({ focused: true });
    act(() => void result.current.connect('beta'));
    await settled();
    expect(run).toHaveBeenCalledTimes(1);
  });

  it('shows the result when the sign-in window itself took the focus', async () => {
    const { blurOnOpen, result, run, succeed } = tabScreen();
    await settled();
    blurOnOpen();
    act(() => void result.current.connect('beta'));
    await settled();
    expect(run).toHaveBeenCalledTimes(1);

    succeed();
    await settled();

    expect(result.current.notice).toEqual({ kind: 'connected', peerApp: 'beta' });
  });
});
