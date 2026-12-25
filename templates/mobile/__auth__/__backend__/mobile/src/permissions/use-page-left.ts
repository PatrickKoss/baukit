import { useCallback, useRef, type RefObject } from 'react';
import { useFocusEffect } from 'expo-router';

/**
 * Runs `leave` when the page closes or another one covers it. `leave` must not change. The ref tells
 * a late answer whether the page is still open.
 */
export function usePageLeft(leave: () => void): RefObject<boolean> {
  const isOpen = useRef(false);
  useFocusEffect(
    useCallback(() => {
      isOpen.current = true;
      return () => {
        isOpen.current = false;
        leave();
      };
    }, [leave]),
  );
  return isOpen;
}
