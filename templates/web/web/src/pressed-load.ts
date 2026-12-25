import { useCallback, useRef } from 'react';
import type { ApiRequestInit } from '@baukit/api-runtime';

interface PressedLoad<T> {
  readonly queryFn: () => Promise<T>;
  /** Runs `refetch` for a press on "Try again". Only its request passes the hold after network failures. */
  readonly press: (refetch: () => Promise<unknown>) => Promise<void>;
}

/** Makes a query function of `load`, which hands its argument to `fetch`. Define `load` outside the component. */
export function usePressedLoad<T>(load: (init: ApiRequestInit) => Promise<T>): PressedLoad<T> {
  const pressed = useRef(false);
  const queryFn = useCallback(() => load({ passNetworkHold: pressed.current }), [load]);
  const press = useCallback(async (refetch: () => Promise<unknown>) => {
    pressed.current = true;
    try {
      await refetch();
    } finally {
      pressed.current = false;
    }
  }, []);
  return { queryFn, press };
}
