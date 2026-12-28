# `@baukit/csp`

The Content Security Policy that generated web and mobile web exports serve, from ADR 0006
section 7. Products keep only their origins. The directives live here, so every product gets the
same policy.

## Exports

| Export                                                        | Does                                                                                                                |
| ------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------- |
| `contentSecurityPolicy(options)`                              | Builds the production policy string.                                                                                |
| `developmentContentSecurityPolicy(options, hmrOrigins)`       | The dev server variant, with inline styles and the HMR socket.                                                      |
| `assertProductionOrigins(origins)`                            | Throws for `http:` origins, embedded credentials and loopback hosts.                                                |
| `originOf(url)`                                               | The origin of a configured URL, or `undefined` when it is unset or blank. A value without a scheme gets `https://`. |
| `hashSource(digest)`                                          | Formats a base64 SHA-256 digest as `'sha256-...'`.                                                                  |
| `inlineScripts(html)`                                         | The text of every inline `<script>` in a page.                                                                      |
| `unhashedInlineScripts(html, policy, hash)`                   | The inline scripts whose hash `script-src` lacks.                                                                   |
| `clerkFrontendApiOrigin(publishableKey)`                      | Decodes the Clerk frontend API origin from a publishable key.                                                       |
| `SECURITY_HEADERS`                                            | The headers sent next to the policy.                                                                                |
| `contentSecurityPolicyTemplate(options)`                      | The production policy with `@NAME@` slots left in, one directive per line.                                          |
| `renderPolicyTemplate(template, values)`                      | Fills the slots of a template with the origins of runtime values and serializes it.                                 |
| `resolvePolicySlots(origins, values)`                         | Replaces slots in `PolicyOrigins` with the origins of their values.                                                 |
| `policySlot(name)`                                            | Formats `@NAME@` for a name matching `^[A-Z][A-Z0-9_]*$`.                                                           |
| `paymentPageContentSecurityPolicy(options)`                   | The strict policy for a page that embeds a payment provider's iframe.                                               |
| `paymentPageContentSecurityPolicyTemplate(options)`           | The same policy with slots left in.                                                                                 |
| `addScriptIntegrity(html, integrityFor)`                      | Adds `integrity` to script tags and module preloads.                                                                |
| `integrityImportMap(integrity)`, `insertImportMap(html, map)` | Pin modules loaded with `import()`.                                                                                 |
| `scriptsWithoutIntegrity(html)`                               | The script URLs that lack `integrity`.                                                                              |

`PolicyOptions` takes `styles` (`'files'` or `'runtime-injected'`), `origins`, `scriptHashes` and
the optional `blobFrames`, `blobWorkers` and `reporting`. `PolicyOrigins` names `api`, `issuer`, `analytics`, `media` and
`suiteHub`, plus the lists `vendorConnect`, `vendorImages`, `vendorScripts` and `vendorFrames`.

## Example

```ts
import {
  assertProductionOrigins,
  contentSecurityPolicy,
  originOf,
  SECURITY_HEADERS,
} from '@baukit/csp';

const origins = {
  api: originOf('https://api.example.com'),
  issuer: originOf('https://identity.example.com'),
};
assertProductionOrigins(origins);

export const headers: Record<string, string> = {
  'Content-Security-Policy': contentSecurityPolicy({ styles: 'files', origins, scriptHashes: [] }),
  ...SECURITY_HEADERS,
};
```

`contentSecurityPolicy` throws on any script source that is not a `'sha256-...'` hash. It leaves out
`upgrade-insecure-requests` only when an origin is plain `http:`. `vendorScripts` adds origins to
`script-src`, `vendorFrames` adds them to `frame-src`, and `blobFrames: true` adds `blob:` to
`frame-src`. `blobWorkers: true` adds `blob:` to `worker-src`, which
[Clerk's browser SDK needs](https://clerk.com/docs/guides/secure/best-practices/csp-headers). A production export calls `assertProductionOrigins`, so the build fails when a local
`.env` leaks into it.

## Runtime origins

A web image that runs unchanged in every environment cannot bake its origins in at build time. The
build calls `contentSecurityPolicyTemplate` with slots such as `api: policySlot('API_URL')` and
writes the result next to the app. Origins that are not slots must be public HTTPS origins. At start
the server fills the slots from its runtime values:

```ts
import { renderPolicyTemplate } from '@baukit/csp';

const policy = renderPolicyTemplate(template, {
  API_URL: 'https://api.example.com',
  POSTHOG_HOST: undefined,
});
```

An unset slot drops out of its directive. A directive left without sources, such as `frame-src`
without an issuer, becomes `'none'`. `upgrade-insecure-requests` drops out when a value is plain
`http:`. A slot without an entry in `values` throws, so a template and its server cannot drift apart
silently.

`SECURITY_HEADERS` sets `Cross-Origin-Opener-Policy` and `Cross-Origin-Resource-Policy` to
`same-origin`, `X-Content-Type-Options` to `nosniff`, and `Referrer-Policy` to `no-referrer`. COEP stays unset because `require-corp`
blocks third-party images and analytics that do not opt in.

`securityHeaders({ popupSignIn, requestUrl })` returns the headers for one request. With
`popupSignIn: false` they are `SECURITY_HEADERS`. With `true`, pages send
`Cross-Origin-Opener-Policy: same-origin-allow-popups`, and the sign-in callback, whose query has
`state` with `code` or `error`, sends no opener policy. The
[frontend guide](../../../docs/guide/frontend.md#sign-in-through-a-popup) says what that gives up.

See the [frontend guide](../../../docs/guide/frontend.md) and
[ADR 0006](../../../docs/adr/0006-browser-token-handling.md).
