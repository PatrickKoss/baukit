# @baukit/csp

## Unreleased

## 0.56.0

### Minor Changes

- Release the coordinated baukit 0.56.0 train.

## 0.55.0

### Minor Changes

- Release the coordinated baukit 0.55.0 train.

## 0.54.0

### Minor Changes

- Release the coordinated baukit 0.54.0 train.

## 0.53.0

### Minor Changes

- Add `blobWorkers` to `PolicyOptions`. It adds `blob:` to `worker-src` and is off by default. Clerk's
  browser SDK runs its timers in a worker from a `blob:` URL. Under `worker-src 'self'` Chromium blocks
  that worker, and the SDK does not fall back to the timers of the page: it refreshes the session once
  after the page loads and never again, also while the tab is in front. `getToken()` still works.

### Minor Changes

- Release the coordinated baukit 0.53.0 train.

## 0.52.0

### Changed

- Test with Playwright 1.66.1.

### Minor Changes

- Release the coordinated baukit 0.52.0 train.

## 0.51.4

### Patch Changes

- Release the coordinated baukit 0.51.4 train.

## 0.51.3

### Patch Changes

- Release the coordinated baukit 0.51.3 train.

## 0.51.2

### Patch Changes

- Release the coordinated baukit 0.51.2 train.

## 0.51.1

### Patch Changes

- Release the coordinated baukit 0.51.1 train.

## 0.51.0

### Minor Changes

- Release the coordinated baukit 0.51.0 train.

## 0.50.0

### Minor Changes

- Release the coordinated baukit 0.50.0 train.

## 0.49.3

### Patch Changes

- Release the coordinated baukit 0.49.3 train.

## 0.49.2

### Patch Changes

- Release the coordinated baukit 0.49.2 train.

## 0.49.1

### Patch Changes

- Release the coordinated baukit 0.49.1 train.

## 0.49.0

- Test with Playwright 1.66.0.

### Minor Changes

- Release the coordinated baukit 0.49.0 train.

## 0.48.0

### Minor Changes

- With popup sign-in, `securityHeaders` sends no opener policy for `/sign-in-popup.html`. A sign-in popup that starts on that page of your app keeps its opener. Before, Chromium and WebKit cut it off on the way to the identity provider, and the result never came back.

### Minor Changes

- Release the coordinated baukit 0.48.0 train.

## 0.47.1

### Patch Changes

- Release the coordinated baukit 0.47.1 train.

## 0.47.0

### Minor Changes

- Release the coordinated baukit 0.47.0 train.

## 0.46.0

### Minor Changes

- Release the coordinated baukit 0.46.0 train.

## 0.45.0

### Minor Changes

- `securityHeaders({ popupSignIn, requestUrl })` returns the security headers for one request. With `popupSignIn: true` a sign-in popup on another origin keeps its opener. `SECURITY_HEADERS` is unchanged. `isSignInCallback` tells whether a request returns from the identity provider.

### Minor Changes

- Release the coordinated baukit 0.45.0 train.

## 0.44.0

### Minor Changes

- Release the coordinated baukit 0.44.0 train.

## 0.43.2

### Patch Changes

- Release the coordinated baukit 0.43.2 train.

## 0.43.1

### Patch Changes

- Release the coordinated baukit 0.43.1 train.

## 0.43.0

### Minor Changes

- Release the coordinated baukit 0.43.0 train.

## 0.42.0

### Minor Changes

- Release the coordinated baukit 0.42.0 train.

## 0.41.1

### Patch Changes

- Release the coordinated baukit 0.41.1 train.

## 0.41.0

### Minor Changes

- Release the coordinated baukit 0.41.0 train.

## 0.40.0

### Minor Changes

- Release the coordinated baukit 0.40.0 train.

## 0.39.0

### Minor Changes

- Release the coordinated baukit 0.39.0 train.

## 0.38.0

### Minor Changes

- Adds `paymentPageContentSecurityPolicy` for pages that embed a payment iframe, `integrity` helpers for script tags and import maps, and an optional `reporting` endpoint (`report-uri`) in `PolicyOptions`.

### Minor Changes

- Release the coordinated baukit 0.38.0 train.

## 0.37.0

### Minor Changes

- 3148c72: Adds `contentSecurityPolicyTemplate`, `renderPolicyTemplate`, `resolvePolicySlots` and `policySlot`. A build writes the policy with `@NAME@` slots for runtime origins and the server fills them at start, so one built app runs against any set of origins. `SECURITY_HEADERS` adds `Referrer-Policy: no-referrer`. `unhashedInlineScripts` also reads a policy whose directives end with a newline, so the build check works on a template.
- Release the coordinated baukit 0.37.0 train.

## 0.36.1

### Patch Changes

- Release the coordinated baukit 0.36.1 train.

## 0.36.0

### Minor Changes

- Release the coordinated baukit 0.36.0 train.

## 0.35.1

### Patch Changes

- Release the coordinated baukit 0.35.1 train.

## 0.35.0

### Minor Changes

- Release the coordinated baukit 0.35.0 train.

## 0.34.1

### Patch Changes

- Release the coordinated baukit 0.34.1 train.

## 0.34.0

### Minor Changes

- Release the coordinated baukit 0.34.0 train.

## 0.33.0

### Minor Changes

- Release the coordinated baukit 0.33.0 train.

## 0.32.0

### Minor Changes

- Release the coordinated baukit 0.32.0 train.

## 0.31.0

### Minor Changes

- Release the coordinated baukit 0.31.0 train.

## 0.30.6

### Patch Changes

- Release the coordinated baukit 0.30.6 train.

## 0.30.5

### Patch Changes

- Release the coordinated baukit 0.30.5 train.

## 0.30.4

### Patch Changes

- Release the coordinated baukit 0.30.4 train.

## 0.30.3

### Patch Changes

- Release the coordinated baukit 0.30.3 train.

## 0.30.2

### Patch Changes

- Release the coordinated baukit 0.30.2 train.

## 0.30.1

### Patch Changes

- Release the coordinated baukit 0.30.1 train.

## 0.30.0

### Minor Changes

- Release the coordinated baukit 0.30.0 train.

## 0.29.0

### Minor Changes

- Release the coordinated baukit 0.29.0 train.

## 0.28.8

### Patch Changes

- Release the coordinated baukit 0.28.8 train.

## 0.28.7

### Patch Changes

- Release the coordinated baukit 0.28.7 train.

## 0.28.6

### Patch Changes

- Release the coordinated baukit 0.28.6 train.

## 0.28.5

### Patch Changes

- Release the coordinated baukit 0.28.5 train.

## 0.28.4

### Patch Changes

- Release the coordinated baukit 0.28.4 train.

## 0.28.3

### Patch Changes

- Release the coordinated baukit 0.28.3 train.

## 0.28.2

### Patch Changes

- Release the coordinated baukit 0.28.2 train.

## 0.28.1

### Patch Changes

- Release the coordinated baukit 0.28.1 train.

## 0.28.0

### Minor Changes

- Release the coordinated baukit 0.28.0 train.

## 0.27.4

### Patch Changes

- Release the coordinated baukit 0.27.4 train.

## 0.27.3

### Patch Changes

- Release the coordinated baukit 0.27.3 train.

## 0.27.2

### Patch Changes

- Release the coordinated baukit 0.27.2 train.

## 0.27.1

### Patch Changes

- Release the coordinated baukit 0.27.1 train.

## 0.27.0

### Minor Changes

- Release the coordinated baukit 0.27.0 train.

## 0.26.7

### Patch Changes

- Release the coordinated baukit 0.26.7 train.

## 0.26.6

### Patch Changes

- Release the coordinated baukit 0.26.6 train.

## 0.26.5

### Patch Changes

- Release the coordinated baukit 0.26.5 train.

## 0.26.4

### Patch Changes

- Release the coordinated baukit 0.26.4 train.

## 0.26.3

### Patch Changes

- Release the coordinated baukit 0.26.3 train.

## 0.26.2

### Patch Changes

- Release the coordinated baukit 0.26.2 train.

## 0.26.1

### Patch Changes

- Release the coordinated baukit 0.26.1 train.

## 0.26.0

### Minor Changes

- Release the coordinated baukit 0.26.0 train.

## 0.25.2

### Patch Changes

- Release the coordinated baukit 0.25.2 train.

## 0.25.1

### Patch Changes

- Release the coordinated baukit 0.25.1 train.

## 0.25.0

### Minor Changes

- Release the coordinated baukit 0.25.0 train.

## 0.24.0

### Minor Changes

- Release the coordinated baukit 0.24.0 train.

## 0.23.0

### Minor Changes

- Release the coordinated baukit 0.23.0 train.

## 0.22.0

### Minor Changes

- Release the coordinated baukit 0.22.0 train.

## 0.21.0

### Minor Changes

- Release the coordinated baukit 0.21.0 train.

## 0.20.0

- Add `PolicyOrigins.vendorScripts` (origins in `script-src`, for example the Clerk frontend API) and `PolicyOrigins.vendorFrames` (extra `frame-src` origins).
- Add `PolicyOptions.blobFrames`, which adds `blob:` to `frame-src`.
- Add `assertProductionOrigins`, which throws for `http:` origins, embedded credentials and loopback hosts (`localhost`, `*.localhost`, `127.*`, `0.0.0.0`, `[::1]`, `[::]`, IPv4-mapped IPv6 loopback).

### Minor Changes

- Release the coordinated baukit 0.20.0 train.

## 0.19.2

### Patch Changes

- Release the coordinated baukit 0.19.2 train.

## 0.19.1

### Patch Changes

- Release the coordinated baukit 0.19.1 train.

## 0.19.0

- Move the Content Security Policy builder out of the web and mobile templates.
- Add `SECURITY_HEADERS` with COOP and CORP `same-origin` and `nosniff`.

### Minor Changes

- Release the coordinated baukit 0.19.0 train.
