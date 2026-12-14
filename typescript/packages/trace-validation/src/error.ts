/** The error classes of the shared trace vectors, plus `invalid_value` for floats and `io` for file writes. */
export type TraceErrorKind =
  'invalid_key' | 'invalid_name' | 'out_of_range' | 'invalid_value' | 'io';

export class TraceError extends Error {
  public constructor(
    public readonly kind: TraceErrorKind,
    message: string,
    options?: { readonly cause: unknown },
  ) {
    super(message, options);
    this.name = 'TraceError';
  }
}
