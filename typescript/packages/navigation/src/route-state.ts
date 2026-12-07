export type DetailRouteState<T> =
  | { readonly status: 'loading' }
  | { readonly status: 'invalid' }
  | { readonly status: 'not-found' }
  | { readonly status: 'error'; readonly error: unknown }
  | { readonly status: 'ready'; readonly value: T };

export interface DetailRouteInput<T> {
  readonly id: string | null;
  readonly isValidId: (id: string) => boolean;
  readonly loading: boolean;
  readonly error: unknown;
  readonly value: T | undefined;
}

/** An invalid id wins over everything, and a loaded value wins over a stale error. */
export function deriveDetailRouteState<T>({
  id,
  isValidId,
  loading,
  error,
  value,
}: DetailRouteInput<T>): DetailRouteState<T> {
  if (id === null || !isValidId(id)) {
    return { status: 'invalid' };
  }
  if (value !== undefined) {
    return { status: 'ready', value };
  }
  if (error !== null && error !== undefined) {
    return { status: 'error', error };
  }
  if (loading) {
    return { status: 'loading' };
  }
  return { status: 'not-found' };
}
