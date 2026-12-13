# `ApiError::rate_limited` takes the wait

`ApiError::rate_limited()` built a `429` without `Retry-After`, so a client had to guess when to come back.
It now takes the wait and sends it, rounded up to whole seconds and never below 1, as `unavailable` does.

## What a product changes

1. Pass the wait the limiter reports:

   ```diff
   -ApiError::rate_limited().with_retry_after(decision.retry_after.as_secs().max(1))
   +ApiError::rate_limited(decision.retry_after)
   ```

2. Where the code keeps no wait, such as a quota that a window resets, pass the time until the window ends.
   Where a limit has no window, pass the limiter's refill interval.
3. Delete code that rounds the wait by hand. `as_secs()` rounds down, so a client that trusted the header
   came back before the limit had room.
