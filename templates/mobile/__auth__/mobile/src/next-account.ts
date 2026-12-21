import { useEffect, useRef } from 'react';

/** Calls `onNextAccount` when another account follows the last one, also with nobody signed in between. */
export function useNextAccount(subject: string | undefined, onNextAccount: () => void): void {
  const lastSubject = useRef<string>(undefined);
  useEffect(() => {
    if (subject === undefined) return;
    const previous = lastSubject.current;
    lastSubject.current = subject;
    if (previous !== undefined && previous !== subject) onNextAccount();
  }, [onNextAccount, subject]);
}
