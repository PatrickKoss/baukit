# Prepare a PCI DSS SAQ A with embedded payment fields

SAQ A is the PCI DSS self-assessment for merchants that never touch card data. Your page embeds the
payment provider's fields in an iframe, and the provider collects the card number. This page lists
what baukit covers on that page and what you still answer.

Since the January 2025 revision, SAQ A no longer lists requirements 6.4.3 (script management) and
11.6.1 (change detection). It asks you to confirm instead that your site is not susceptible to
script attacks. You can base that answer on the controls below, or on your provider's written
confirmation. Read the current SAQ A and
[PCI SSC FAQ 1588](https://www.pcisecuritystandards.org/faqs/1588/) before you sign it.

## Turn on the payment page policy

Set the provider's frame origins in `web/csp/origins.ts`:

```ts
export const PAYMENT_PROVIDER: PaymentProvider | undefined = {
  providerFrames: ['https://fields.provider.example'],
};
```

The web image sends one policy for the whole app, so every page gets the strict one. It frames only
the provider, and it allows calls to your own origin, the API and the sign-in provider. It blocks
analytics, remote images and the suite hub. If the provider needs a loader script on your page, add
its origin to `providerScripts`. Baukit cannot pin or inventory that script, so you must record it.

Mobile web exports use `@baukit/csp` without this preset, integrity or reports. Do not embed payment
fields there.

## What baukit covers

| Topic | Control |
|---|---|
| Only authorized scripts run | `script-src` allows your own origin and listed providers, never `'unsafe-inline'` |
| Scripts are unchanged | every script tag has `integrity`, and an import map covers `import()` |
| Script inventory | `web/csp/script-inventory.json` lists each script with its purpose and hash |
| Detection | browsers post blocked scripts to `/csp-reports`, and the log collector ships them to Loki |

`pnpm build` fails when it emits a script that has no purpose in the inventory. Run
`pnpm run scripts:inventory` to add it and refresh the hashes, write its purpose, and commit the
file. Hashes change with every code change, so a stale hash prints a notice and does not fail the
build. `dist/script-inventory.json` has the exact hashes of each build. Keep it with the release.

The "CSP violation reports" panel on the service dashboard shows the reports. Each one
has the page, the blocked URL, the source file, the directive and the line number. Of each URL nginx logs
the origin and the first path segment, because the rest can hold a code. Behind an ingress all visitors share one
rate limit, and a flood can suppress reports. To query Loki directly:

```text
{service="<product>-web"} |= "csp_violation_report" | json
```

## What you still answer

- Your provider is PCI DSS compliant, and you keep its current attestation.
- You never store, process or transmit card data, on paper either.
- An approved scanning vendor scans your site every quarter.
- Who may change the site, how they sign in, and how fast you install security patches.
- Your provider contracts and your incident response plan.
- Someone reads the violation reports. Baukit ships no alert for them.
- Someone compares the served page and its headers with the release if your assessor asks for
  requirement 11.6.1. A violation report shows a blocked script, not a changed header.

## Reference

- [Compliance](compliance.md)
- [Frontend](frontend.md)
- [`@baukit/csp`](../../typescript/packages/csp/README.md)
