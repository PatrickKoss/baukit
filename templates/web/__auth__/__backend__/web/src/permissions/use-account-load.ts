import { useCallback, useRef } from 'react';
import type { ApiRequestInit } from '@baukit/api-runtime';
import { useAsyncData, type AsyncData } from '@baukit/async/react';

export interface AccountLoad<T> extends AsyncData<T> {
  /** For a press on "Retry", which reaches the server although earlier calls got no answer. */
  readonly retry: () => void;
}

/** Loads data of the signed-in account. `load` must not change between renders. */
export function useAccountLoad<T>(load: (init: ApiRequestInit) => Promise<T>): AccountLoad<T> {
  const pressed = useRef(false);
  const data = useAsyncData(
    useCallback(
      (signal: AbortSignal) => {
        const passNetworkHold = pressed.current;
        pressed.current = false;
        return load({ signal, passNetworkHold });
      },
      [load],
    ),
  );
  const { reload } = data;
  const retry = useCallback(() => {
    pressed.current = true;
    reload();
  }, [reload]);
  return { ...data, retry };
}
