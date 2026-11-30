# Security policy

## Reporting a vulnerability

Report vulnerabilities through GitHub private vulnerability reporting on this repository
(Security tab, "Report a vulnerability"). Do not open a public issue. Include the affected crate or
package and version, steps to reproduce, and the impact you expect.

## Response targets

| Step | Target |
|---|---|
| Acknowledge the report | 3 business days |
| First assessment with a severity | 10 business days |
| Fix or mitigation for critical and high severity | 30 days |
| Fix for medium and low severity | next minor release |

We agree on a disclosure date with you, at the latest 90 days after the report. We credit
reporters in the advisory unless they ask us not to.

## Supported versions

Only the latest minor release of the baukit crates, npm packages and CLI receives security fixes.
Products pin a baukit version; upgrade to the release that carries the fix.

## Coordinated vulnerability disclosure

This file is baukit's coordinated vulnerability disclosure policy. When a reported vulnerability is
actively exploited, or an incident affects baukit's security, we follow
[docs/incident-response.md](docs/incident-response.md), which lists the CRA, GDPR and BSIG
reporting deadlines.

Products generated with `baukit new` get their own `SECURITY.md` and an RFC 9116
`/.well-known/security.txt`; see [docs/guide/security.md](docs/guide/security.md).
