import { useDeferredValue, useEffect, useRef } from 'react';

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

/**
 * Whether the signed-in screens may show for `subject`. False for one render when another account
 * follows with nobody signed in between. The route guard then drops the screens of the one before,
 * and Back cannot return to them.
 */
export function useAccountGuard(subject: string | undefined): boolean {
  const rendered = useDeferredValue(subject);
  return subject !== undefined && (rendered === undefined || rendered === subject);
}
