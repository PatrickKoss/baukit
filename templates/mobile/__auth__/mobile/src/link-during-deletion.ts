import { useCallback, useEffect } from 'react';
import type { ProductProfileErasureResult } from '@baukit/data-contracts';
import { useOpenLink } from '@baukit/navigation/expo-router';

import type { OpenedLink } from './opened-link';

type Phase = 'none' | 'running' | 'failed';

let phase: Phase = 'none';
let heldLink: OpenedLink['href'] | null = null;

/** Whether the page of the deletion stays open when `link` arrives. The last link waits. */
export function staysOnDeletion(link: OpenedLink | null): boolean {
  if (phase === 'none') return false;
  if (link !== null) heldLink = link.href;
  return true;
}

function endWith(next: Phase): void {
  if (phase === 'running') phase = next;
  if (next === 'none') heldLink = null;
}

/** No page lies below the result once the session is gone, so a later link may replace it. */
function endAccount(): void {
  if (phase === 'failed') phase = 'none';
  heldLink = null;
}

function takeHeldLink(): OpenedLink['href'] | null {
  const link = heldLink;
  phase = 'none';
  heldLink = null;
  return link;
}

/** Whether the server still has the profile, or nobody knows it. */
function mayBeKept({ status }: ProductProfileErasureResult): boolean {
  return status === 'server-failure' || status === 'ambiguous';
}

type Erase = () => Promise<ProductProfileErasureResult>;

/**
 * Keeps the page open while the deletion runs, so that a link cannot hide the result. After a failed
 * deletion the last link opens when the person leaves the page. It is dropped when the profile or the
 * session is gone.
 */
export function useLinksAfterDeletion(
  subject: string | undefined,
): (erase: Erase) => ReturnType<Erase> {
  const openLink = useOpenLink();
  useEffect(
    () => () => {
      const link = takeHeldLink();
      if (link !== null) openLink(link);
    },
    [openLink],
  );
  useEffect(() => endAccount, [subject]);
  return useCallback(async (erase) => {
    phase = 'running';
    try {
      const result = await erase();
      endWith(mayBeKept(result) ? 'failed' : 'none');
      return result;
    } catch (cause) {
      endWith('failed');
      throw cause;
    }
  }, []);
}
