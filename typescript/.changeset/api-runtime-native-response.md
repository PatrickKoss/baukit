---
'@baukit/api-runtime': patch
---

`fetch` returns the transport's own `Response` again instead of re-wrapping its body in a `ReadableStream`. The wrap made Chromium report some completed requests as `net::ERR_ABORTED` after the full body had arrived, so Playwright's `response.finished()` never resolved. The caller's abort still reaches the transport while the body streams, through `AbortSignal.any`. On runtimes without `AbortSignal.any`, it reaches the transport until the headers arrive.
