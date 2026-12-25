import { useEffect, useState } from 'react';

const TYPING_PAUSE_MS = 400;

/** The text after a pause in the typing, so that not every letter starts a search. */
export function useSettledText(text: string): string {
  const [settled, setSettled] = useState(text);
  useEffect(() => {
    const timer = setTimeout(
      () => {
        setSettled(text);
      },
      text === '' ? 0 : TYPING_PAUSE_MS,
    );
    return () => {
      clearTimeout(timer);
    };
  }, [text]);
  return text === '' ? '' : settled;
}
