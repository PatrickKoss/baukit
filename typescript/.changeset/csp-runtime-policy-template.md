---
'@baukit/csp': minor
---

Adds `contentSecurityPolicyTemplate`, `renderPolicyTemplate`, `resolvePolicySlots` and `policySlot`. A build writes the policy with `@NAME@` slots for runtime origins and the server fills them at start, so one built app runs against any set of origins. `SECURITY_HEADERS` adds `Referrer-Policy: no-referrer`. `unhashedInlineScripts` also reads a policy whose directives end with a newline, so the build check works on a template.
