import type { CacheEntry } from './cache-strategy.js';

/** The part of a `Response` that decides whether the worker may store it. */
export interface FetchLikeResponse {
  readonly headers: { get(name: string): string | null };
  readonly type?: string;
  readonly redirected?: boolean;
}

const FORBIDDING_DIRECTIVES: readonly string[] = ['no-store', 'private'];

/** `opaque` hides the headers of the answer, and `opaqueredirect` leads to another address. */
const UNSTORABLE_TYPES: readonly string[] = ['opaque', 'opaqueredirect'];

function forbidsStorage(cacheControl: string | null): boolean {
  return (cacheControl ?? '').split(',').some((directive) => {
    const [name = ''] = directive.split('=');
    return FORBIDDING_DIRECTIVES.includes(name.trim().toLowerCase());
  });
}

export function mayStore(response: FetchLikeResponse, entry: CacheEntry): boolean {
  if (entry === 'none' || response.redirected === true) {
    return false;
  }
  if (response.type !== undefined && UNSTORABLE_TYPES.includes(response.type)) {
    return false;
  }
  return entry === 'named' || !forbidsStorage(response.headers.get('cache-control'));
}
