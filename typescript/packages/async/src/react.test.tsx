// @vitest-environment jsdom
import { act, cleanup, renderHook } from '@testing-library/react';
import { StrictMode } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { useAsyncAction, useAsyncData, type AsyncLoad } from './react.js';

const failure = new Error('offline');

afterEach(cleanup);

async function settle(change: () => void): Promise<void> {
  await act(async () => {
    change();
    await Promise.resolve();
  });
}

describe('useAsyncData', () => {
  it('is running on the first render and then done', async () => {
    const answer = Promise.withResolvers<string>();
    const load = (): Promise<string> => answer.promise;
    const { result } = renderHook(() => useAsyncData(load), { wrapper: StrictMode });
    expect(result.current.state).toEqual({ status: 'running' });
    await settle(() => {
      answer.resolve('a');
    });
    expect(result.current.state).toEqual({ status: 'done', value: 'a' });
  });

  it('stays idle without a load function', () => {
    const { result } = renderHook(() => useAsyncData(undefined));
    expect(result.current.state).toEqual({ status: 'idle' });
  });

  it('reports a load that throws before it returns a promise', async () => {
    const load = (): Promise<string> => {
      throw failure;
    };
    const { result } = renderHook(() => useAsyncData(load));
    await settle(() => undefined);
    expect(result.current.state).toEqual({ status: 'failed', error: failure });
  });

  it('keeps the latest value through a reload that fails', async () => {
    const load = vi
      .fn<AsyncLoad<string>>()
      .mockResolvedValueOnce('a')
      .mockRejectedValueOnce(failure);
    const { result } = renderHook(() => useAsyncData(load));
    await settle(() => undefined);
    act(() => {
      result.current.reload();
    });
    await settle(() => undefined);
    expect(result.current.state).toEqual({ status: 'failed', error: failure });
    expect(result.current.latest).toBe('a');
  });

  it('drops the answer of an earlier load and never shows its value', async () => {
    const first = Promise.withResolvers<string>();
    const second = Promise.withResolvers<string>();
    const loadFirst = (): Promise<string> => first.promise;
    const loadSecond = (): Promise<string> => second.promise;
    const { result, rerender } = renderHook(({ load }) => useAsyncData(load), {
      initialProps: { load: loadFirst },
    });
    rerender({ load: loadSecond });
    await settle(() => {
      second.resolve('second');
    });
    await settle(() => {
      first.resolve('first');
    });
    expect(result.current.state).toEqual({ status: 'done', value: 'second' });
    expect(result.current.latest).toBe('second');
  });

  it('aborts on unmount and ignores the late answer', async () => {
    const answer = Promise.withResolvers<string>();
    const signals: AbortSignal[] = [];
    const load = (signal: AbortSignal): Promise<string> => {
      signals.push(signal);
      return answer.promise;
    };
    const renders = vi.fn();
    const { unmount } = renderHook(() => {
      renders();
      return useAsyncData(load);
    });
    unmount();
    const rendersAtUnmount = renders.mock.calls.length;
    await settle(() => {
      answer.reject(failure);
    });
    expect(signals.map((signal) => signal.aborted)).toEqual([true]);
    expect(renders).toHaveBeenCalledTimes(rendersAtUnmount);
  });
});

describe('useAsyncAction', () => {
  it('ignores a second run in the same tick and allows one after the first ends', async () => {
    const answer = Promise.withResolvers<string>();
    const action = vi.fn((_id: string) => answer.promise);
    const { result } = renderHook(() => useAsyncAction(action));
    expect(result.current.state).toEqual({ status: 'idle' });
    act(() => {
      result.current.run('a');
      result.current.run('b');
    });
    expect(result.current.state).toEqual({ status: 'running' });
    await settle(() => {
      answer.resolve('saved');
    });
    expect(result.current.state).toEqual({ status: 'done', value: 'saved' });
    await settle(() => {
      result.current.run('c');
    });
    expect(action.mock.calls).toEqual([['a'], ['c']]);
  });

  it('keeps the newer run when a run from before a reset fails late', async () => {
    const first = Promise.withResolvers<string>();
    const second = Promise.withResolvers<string>();
    const action = vi
      .fn<() => Promise<string>>()
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise);
    const { result } = renderHook(() => useAsyncAction(action));
    act(() => {
      result.current.run();
    });
    act(() => {
      result.current.reset();
    });
    expect(result.current.state).toEqual({ status: 'idle' });
    act(() => {
      result.current.run();
    });
    await settle(() => {
      first.reject(failure);
    });
    expect(result.current.state).toEqual({ status: 'running' });
    await settle(() => {
      second.resolve('saved');
    });
    expect(result.current.state).toEqual({ status: 'done', value: 'saved' });
  });

  it('handles a rejection that arrives after unmount', async () => {
    const answer = Promise.withResolvers<string>();
    const { result, unmount } = renderHook(() => useAsyncAction(() => answer.promise));
    act(() => {
      result.current.run();
    });
    unmount();
    await settle(() => {
      answer.reject(failure);
    });
    expect(result.current.state).toEqual({ status: 'running' });
  });
});
