# Feature flags

A product declares its flags in `flags.toml`, reads them in Rust through `baukit-flags` and in web
and native clients through `@baukit/flags-core`, and serves their values from flagd in the release
namespace. [ADR 0038](../adr/0038-feature-flags-through-flagd.md) records why.

## Declare a flag

```toml
[output]
rust = "backend/crates/my-product-domain/src/flags.rs"
typescript = ["web/src/flags.ts", "mobile/src/flags.ts"]
flagd = "deploy/flags/flagd.json"

[[flag]]
key = "new-checkout"
type = "boolean"
default = false
value = true
owner = "payments"
expires = "2027-03-01"
kind = "release"
description = "Serves the new checkout."
```

| Field | Meaning |
|---|---|
| `key` | Lower case letters, digits, `-` and `.`, starting with a letter. |
| `type` | `boolean`, `string`, `integer` or `float`. |
| `default` | The value the code uses when flagd is down or has no answer. |
| `value` | The value flagd serves. Without it flagd serves `default`. |
| `owner` | The team that decides about the flag. |
| `kind` | `release` (ship code dark), `ops-killswitch` (turn a feature off in an incident), `experiment` or `permission`. |
| `expires` | Required for `release` and `experiment`. |
| `description` | What changes when the flag is on. |

Then generate the code and the flagd file:

```sh
baukit generate flags
```

It writes a `FlagKey` constant per flag for Rust, a `FlagKey` type and `FLAG_DEFAULTS` for
TypeScript, and the flagd flag file. `baukit generate flags --check` fails when a committed file
differs.

## Read a flag

In Rust, pick the adapter at startup and pass the port to the services:

```rust
let flags = Flags::Flagd(Box::new(FlagdOfrep::in_cluster(url)?));
let context = EvaluationContext::for_subject(subject_id);
let enabled = flags.flag(flags::NEW_CHECKOUT, &context).await.value;
```

Use `Flags::Static(StaticFlags::new().with_value("new-checkout", true))` in tests, and
`BAUKIT_FLAG_NEW_CHECKOUT=true` to override a static flag through the environment. The
[`baukit-flags` README](../../rust/crates/baukit-flags/README.md) covers the result type and the
error codes.

In web and native clients, the server renders the values a page needs, and `useFlag` reads them
from an in-memory store. `createOfrepProvider` refreshes them through the product API. The
[`@baukit/flags-core` README](../../typescript/packages/flags-core/README.md) shows both. Never put
a flag value into browser storage.

## Serve the values

Set `flags.enabled: true` in the chart values and put the generated flagd file into `flags.config`.
The chart runs flagd beside the API, gives the API and worker the OFREP URL, and lets only them
reach flagd on the OFREP port. A change to `flags.config` updates the ConfigMap, and flagd picks it
up without a restart.

## Flip, check and delete

- Flip a value: change `value` in `flags.toml`, regenerate, and roll out the new `flags.config`. The
  [flag flip runbook](../runbooks/platform/feature-flag-flip.md) has the steps, including the
  incident path.
- `baukit check flags` fails on an undeclared key in the code, a declared flag nothing uses, a
  missing owner, description or expiry, a default of the wrong type, a stale generated file and a
  `release` flag past its expiry. An expired flag of another kind is a note.
- Delete a flag at expiry: remove the branch the code no longer needs, then the declaration, then
  regenerate. The `baukit-flags` agent skill walks through it.

## Watch them

Every evaluation adds a `feature_flag.evaluation` event to the current span and counts
`baukit_feature_flag_evaluations_total{key,variant,reason}`. The service overview dashboard shows
the rate per key, variant and reason. A `reason` of `ERROR` means the service could not reach
flagd and served the code default.
