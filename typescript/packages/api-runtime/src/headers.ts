/** The request ID header accepted and returned by `baukit-http`. */
export const REQUEST_ID_HEADER = 'x-request-id' as const;

/** The response header of a `503` from `baukit-http` that applies to every route of the service. */
export const UNAVAILABLE_SCOPE_HEADER = 'x-baukit-unavailable-scope' as const;

/** The request header that carries a mutation's idempotency key. */
export const IDEMPOTENCY_KEY_HEADER = 'idempotency-key' as const;
