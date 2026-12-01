# Security policy

## Reporting a vulnerability

Email security@{{ context.gitops.domain }}. Do not open a public issue. Include the affected
component and version, steps to reproduce, and the impact you expect. The same contact is in
`/.well-known/security.txt` on every public origin of {{ context.app_name }}.

## Response targets

| Step | Target |
|---|---|
| Acknowledge the report | 3 business days |
| First assessment with a severity | 10 business days |
| Fix or mitigation for critical and high severity | 30 days |
| Fix for medium and low severity | next release |

We agree on a disclosure date with you, at the latest 90 days after the report, and credit you
unless you ask us not to.

## Supported versions

Only the version currently deployed in production receives security fixes. Mobile users must
update to the latest store release.

## Coordinated vulnerability disclosure

This file is the coordinated vulnerability disclosure policy. When you publish it on a page, add
`Policy: <its URL>` to every `security.txt`. Actively exploited vulnerabilities and incidents follow
[docs/incident-response.md](docs/incident-response.md).

## Keeping security.txt current

`baukit check security-txt` fails when `Expires` is missing, has passed, is within 30 days, or is
more than a year ahead, and when `Contact` is missing. Run `baukit check security-txt --update` to
set `Expires` 364 days ahead in every `security.txt`, then commit and deploy.
