---
name: baukit-flags
description: Add a feature flag to a Baukit product, flip a kill switch or release flag through flagd, and delete a flag at its expiry, keeping `flags.toml`, the generated code and `baukit check flags` in step. Use when someone wants to ship code dark, turn a feature off in an incident, run an experiment behind a flag, or when `baukit check flags` reports an expired, unused or undeclared flag.
---

# Work with feature flags

Read `docs/guide/feature-flags.md` in the Baukit checkout the product pins first. Flags live in `flags.toml` at the product root; everything else is generated from it.

## Arguments

Read them from `$ARGUMENTS` (Claude Code passes the text after `/baukit-flags`; in Codex, take them from the request).

| Argument | Default | Meaning |
|---|---|---|
| action | none | `add <key>`, `flip <key> <value>` or `delete <key>`. |
| `--kind KIND` | `release` | For `add`: `release`, `ops-killswitch`, `experiment` or `permission`. |

## Add a flag

1. Pick the kind. `release` hides unfinished code and goes away after launch. `ops-killswitch` turns a working feature off in an incident and stays. `experiment` compares variants and ends. `permission` gates a feature by plan or role and stays.
2. Add a `[[flag]]` entry: `key`, `type`, `default`, `owner`, `kind`, `description`, and for `release` and `experiment` an `expires` date at most three months out. The `default` is what users get when flagd is down, so make it the safe value: off for a new feature, on for a kill switch.
3. Run `baukit generate flags` and commit the generated files with `flags.toml`.
4. Read the flag through the generated constant: `flags.flag(flags::NEW_CHECKOUT, &context).await.value` in Rust, `useFlag('new-checkout', FLAG_DEFAULTS['new-checkout'])` in React. Evaluate once per request or screen and pass the value down; do not read the same flag in many layers.
5. Test both values. In Rust, build `Flags::Static(StaticFlags::new().with_value("new-checkout", true))` and the default; in TypeScript, `createFlagStore` with each value. A flag with only the on path tested hides a broken off path, which is the one an incident needs.
6. Run `baukit check flags`.

Never put a flag value, or a user attribute used for targeting, in browser storage. The evaluation context goes to flagd only, in the cluster.

## Flip a flag

Follow `docs/runbooks/platform/feature-flag-flip.md` in the Baukit checkout:

1. Change `value`, never `default`, in `flags.toml`.
2. Run `baukit generate flags` and commit.
3. Roll the regenerated flagd file out as the environment's `flags.config`. Through Git by default; in an incident a person may edit the `<release>-flagd` ConfigMap first and land the same change in Git right after.
4. Check `baukit_feature_flag_evaluations_total` for the new variant. A `reason` of `ERROR` means the services do not reach flagd and serve the default.

An agent proposes the ConfigMap edit; a person runs it.

## Delete a flag at expiry

`baukit check flags` fails once a `release` flag passes its `expires` date, and notes it for other kinds.

1. Decide the outcome with the owner: keep the new path (usual), or keep the old one.
2. Remove the losing branch and the flag read from the code, in Rust and TypeScript. Remove the tests of the losing path, keep those of the winner.
3. Remove the `[[flag]]` entry and run `baukit generate flags`.
4. Run `baukit check flags`; it fails on any read of the key that is left.
5. Roll out the new `flags.config` after the code that no longer reads the flag is live, never before: an old pod still reading the key would get its default.

Moving `expires` instead is a decision for the owner, with a reason in the commit message.

## Verify

- `baukit generate flags --check` and `baukit check flags` pass.
- Both values of every new flag have a test.
- The product's gate passes.
