# An open circuit breaker gets its own arm

`EgressError::CircuitOpen` and `EgressError::Saturated` mean that the client sent no request. A `_` arm turns
them into the same error as a failed call. A job then spends its attempts while the breaker is open, and an
API answer loses the time the breaker still needs. The rule `rust-egress-error-catch-all` of
`baukit check patterns` fails on such a `match`.

## What a product changes

1. Give both variants an arm that keeps the wait:

   ```rust,ignore
   fn lookup_error(error: &EgressError) -> LookupError {
       match error {
           EgressError::CircuitOpen { .. } | EgressError::Saturated => {
               LookupError::CoolingDown(error.retry_class().retry_after())
           }
           EgressError::Timeout => LookupError::Timeout,
           _ => LookupError::Unavailable,
       }
   }
   ```

2. Return `JobError::deferred` for it in the job handler, before the code that records a failed attempt. A
   deferred job keeps its attempts.
3. Return `ApiError::unavailable` with the wait in an API handler.
4. Check an adapter that separates calls that may have reached the provider from calls that did not. An open
   breaker belongs to the second group, so the job may repeat the call.

The rule reads one function at a time. It does not see `let EgressError::Status { .. } = error else { .. }`
and not a `_` arm on the product's own error type further up, so check those by hand.
