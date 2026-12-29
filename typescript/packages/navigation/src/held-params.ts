import { useEffect, useState } from 'react';

/** The secrets of a held page by name: `token` for `[token]`, and the secret query parameters. */
export type HeldParams = Readonly<Partial<Record<string, string>>>;

/** A page with a secret, split into the address to open and the secrets that it leaves out. */
export interface HeldPage<Pattern extends string = string> {
  readonly pattern: Pattern;
  /** The link with its secrets. Give it only to the server that holds it during the sign-in. */
  readonly route: string;
  /** The address of the page without its secrets. */
  readonly opensAt: string;
  readonly params: HeldParams;
}

let held: Pick<HeldPage, 'pattern' | 'params'> | null = null;
const readers = new Set<() => void>();
const forgetters = new Set<() => void>();

/** Keeps the secrets of a page in memory until the screen at `opensAt` reads them. */
export function holdParams({ pattern, params }: HeldPage): void {
  held = { pattern, params };
  for (const read of readers) read();
}

/** Forgets the secrets, also those that a screen shows. Call it when the account changes or ends. */
export function dropHeldParams(): void {
  held = null;
  for (const forget of forgetters) forget();
}

function peek(pattern: string): HeldParams | null {
  return held?.pattern === pattern ? held.params : null;
}

/**
 * Returns the secrets of the page that the app opened at the `opensAt` of `pattern`, else `null`.
 * The screen gets them once and keeps them while it is mounted. After a reload there are none, and
 * the screen asks the person to open the link again. Redeem a code only after a press.
 */
export function useHeldParams(pattern: string): HeldParams | null {
  const [params, setParams] = useState(() => peek(pattern));
  useEffect(() => {
    const read = (): void => {
      const next = peek(pattern);
      if (next === null) return;
      held = null;
      setParams(next);
    };
    const forget = (): void => {
      setParams(null);
    };
    read();
    readers.add(read);
    forgetters.add(forget);
    return () => {
      readers.delete(read);
      forgetters.delete(forget);
    };
  }, [pattern]);
  return params;
}
