// @vitest-environment jsdom
import { act, cleanup, renderHook } from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, describe, expect, it } from 'vitest';
import { FlagStoreProvider, useFlag } from './react.js';
import { createFlagStore } from './store.js';

afterEach(cleanup);

describe('useFlag', () => {
  it('reads the default without a provider', () => {
    const { result } = renderHook(() => useFlag('new-checkout', false));
    expect(result.current).toBe(false);
  });

  it('reads the store and rerenders when it changes', () => {
    const store = createFlagStore({ 'new-checkout': true });
    const wrapper = ({ children }: { children: ReactNode }): ReactNode => (
      <FlagStoreProvider store={store}>{children}</FlagStoreProvider>
    );
    const { result } = renderHook(() => useFlag('new-checkout', false), { wrapper });
    expect(result.current).toBe(true);
    act(() => {
      store.replace({ 'new-checkout': false });
    });
    expect(result.current).toBe(false);
  });
});
