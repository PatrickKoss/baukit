# Settings of `baukit check`

`baukit check` reads its settings from `baukit-check.toml` at the checked root. The file is optional, and
without it every default below applies. An unknown key, an unknown kind of suppression, a value of the wrong
type or a file size limit above its default is a config error with exit code 2.

The [CLI reference](cli.md#baukit-check) says what each check looks for. This page says how to set it.

## When a finding is false

First show that it is false. Read what the rule protects, then name the fact in your code that makes the
finding wrong. "The check is too strict" is no such fact. "One process writes this table, and the chart runs
it with one replica" is one.

Then pick the first of these that fits:

1. A key that tells the check what it cannot know, such as `patterns.global-tables` for a table without owners.
2. A waiver with a reason. It covers one finding, and it fails once that finding is gone.
3. An excluded path, for code that is not yours, such as a vendored directory.
4. `level = "report"` for a rule or a check, for the time you need to fix many findings.

Coding agents may do 1 and 2 when they can show that the finding is false, and they name the entry in their
final message. An excluded path, a lower level or a higher limit needs a yes from a person. If a rule is wrong
for every product, open an issue in baukit too, because each waiver hides the bug in one repository only.

## Settings that checks share

`overflow`, `protocols` and `login-theme` take these keys. Write the name in place of `<check>`. The other
checks have only the keys in their own section below.

| Key | Default | What it does |
| --- | --- | --- |
| `<check>.level` | `"enforce"` | `"enforce"` fails on a finding. `"report"` prints findings as `note:` lines and passes. `"off"` skips the check. |
| `<check>.level-reason` | none | Why the level is lower. Without it the lower level is a finding and has no effect. A `level-reason` without a lower level is a finding too. |
| `<check>.rules.<rule>.level` | the level of the check | The same three levels for one rule. It wins over the level of the check, so a rule on `"enforce"` still fails when the check is `"off"`. |
| `<check>.rules.<rule>.reason` | none | Why the level of the rule is lower. Without it the lower level is a finding and has no effect. |
| `<check>.exclude[].paths` | required | A glob from the checked root. `*` stays within one directory, `**` crosses them. |
| `<check>.exclude[].reason` | none | Why the check does not apply there. An entry without one is a finding and excludes nothing. |
| `<check>.waivers[].rule` | required | The rule whose finding you accept. |
| `<check>.waivers[].reason` | none | Why the finding is false. A waiver without one is a finding and waives nothing. |

A waiver also names its target with a key of the check, for example `table` for
[`protocols`](#protocols).

- Exceptions must stay in use. A waiver that matches no finding fails, and so does an `exclude` entry that
  hides nothing. The check does not test the waivers of a rule on `"off"`, nor any `exclude` entry while a
  rule is `"off"`.
- Mistakes in the settings fail on every level: an unknown rule, a missing reason, a waiver that is out of use.
- An excluded file is still read. A finding goes away only when all its places are excluded, so a table written
  from several crates stays a finding until you exclude them all.
- The summary counts what you turned down, for example
  `protocols: 2 waived, 1 path excluded, 1 rule on report`. A waiver that accepts nothing counts as
  unused, for example `docs: 1 waived, 1 unused`.

Start with the whole check on `report`, then enforce it rule by rule:

```toml
[protocols]
level = "report"
level-reason = "First run after the upgrade, the findings are in issue 42."
exclude = [{ paths = "vendor/**", reason = "Copied from upstream, which tests it." }]

[protocols.rules]
proto-ts-weblock = { level = "enforce" }
```

## `file-size`

The section is `file_size`, with an underscore.

| Key | Default | What it does |
| --- | --- | --- |
| `file_size.rust-max-lines` | `1000` | The most lines of a Rust file. A value above the default is a config error. |
| `file_size.ts-max-lines` | `500` | The most lines of a TypeScript file. A value above the default is a config error. |
| `file_size.allowlist.<path>` | none | The line count of a file that is over the limit. The file may shrink but not grow. The entry fails when the file is gone, is within the limit, or has no limit, as tests and generated code have none. |

```toml
[file_size]
rust-max-lines = 800

[file_size.allowlist]
"src/legacy.rs" = 1240
```

## `suppressions`

Each key is the number of suppressions of one kind that the repository may hold. A kind you leave out may
occur 0 times. `baukit check suppressions --update` lowers each number to the current count and never raises one.

| Key | Default | What it counts |
| --- | --- | --- |
| `suppressions.max.rust-allow` | `0` | `#[allow(...)]` |
| `suppressions.max.rust-expect` | `0` | `#[expect(...)]` |
| `suppressions.max.eslint-disable` | `0` | `eslint-disable` comments |
| `suppressions.max.ast-grep-ignore` | `0` | `ast-grep-ignore` comments |
| `suppressions.max.ts-expect-error` | `0` | `@ts-expect-error` |
| `suppressions.max.ts-ignore` | `0` | `@ts-ignore`, which also fails by itself |
| `suppressions.max.prettier-ignore` | `0` | `prettier-ignore` comments |
| `suppressions.max.noqa` | `0` | `# noqa` |
| `suppressions.max.type-ignore` | `0` | `# type: ignore` |
| `suppressions.max.nosec` | `0` | `# nosec` |
| `suppressions.max.shellcheck-disable` | `0` | `# shellcheck disable=` |
| `suppressions.max.nolint` | `0` | `//nolint` in Go |

[`lint/README.md`](../../lint/README.md) shows the reason that each form needs.

```toml
[suppressions.max]
rust-expect = 3
noqa = 1
```

## `patterns`

| Key | Default | What it does |
| --- | --- | --- |
| `patterns.adapter-crates.<crate>` | none | The reason why a directory under `backend/crates/` holds an adapter. `rust-ambient-time-rng` skips it. An entry without a reason, for a directory that does not exist, or one that no finding needs, is a finding. |
| `patterns.global-tables.<table>` | none | The reason why the rows of a table have no owner. `rust-sql-unscoped-by-id` skips queries on it. An entry without a reason, or one that no query needs, is a finding. |

```toml
[patterns.adapter-crates]
shop-bank-client = "Signs each request with the time, as the bank asks."

[patterns.global-tables]
currencies = "Reference data that every user reads."
```

## `overflow`

It takes the [shared settings](#settings-that-checks-share) and this one:

| Key | Default | What it does |
| --- | --- | --- |
| `overflow.waivers[].package` | none | The target of a waiver, the name of a package. `"*"` stands for a whole workspace without a root package. |

```toml
[[overflow.waivers]]
rule = "overflow-disabled"
package = "decoder"
reason = "Its format defines wrapping sums, and this version has no wrapping_add."
```

## `protocols`

[Lease tables](lease-tables.md) shows the entry, model and test for a table that workers claim rows from.

It takes the [shared settings](#settings-that-checks-share) and these:

| Key | Default | What it does |
| --- | --- | --- |
| `protocols.lease-columns` | `[]` | More column names that `proto-sql-lease` treats as a lease. |
| `protocols.max-without-model` | `0` | How many entries of `models/protocols.toml` may have no `model`. An entry with a model that baukit ships, such as `baukit:JobLease`, has one. A value above the default needs `max-without-model-reason`. A value above the number of such entries is a finding. |
| `protocols.max-without-model-reason` | none | Why the limit is higher. The check prints it as a note. Without it the raise is a finding. A reason without a raise is a finding too. |
| `protocols.waivers[].table` | none | The target for `proto-sql-lease`, `proto-sql-claim` and `proto-sql-monotonic`. |
| `protocols.waivers[].function` | none | The target for `proto-sql-foreign-lease`, `proto-ts-weblock` and `proto-ts-broadcast`, as `path#function`. |
| `protocols.waivers[].protocol` | none | The target for `proto-register`, the `name` of an entry in `models/protocols.toml`. |

```toml
[protocols]
lease-columns = ["held_until"]
max-without-model = 1
max-without-model-reason = "The draft lock guards one stored value. Its test runs random orders."

[[protocols.waivers]]
rule = "proto-sql-lease"
table = "seats"
reason = "reserved_until shows a customer how long the seat is held. No worker claims a row."
```

Too many entries without a model are a finding at the level of `proto-register`. No waiver or `exclude`
accepts it: raise the number.

## `login-theme`

It takes the [shared settings](#settings-that-checks-share) and these:

| Key | Default | What it does |
| --- | --- | --- |
| `login-theme.waivers[].pair` | none | The target of a waiver, a text and what lies behind it. The [CLI reference](cli.md#login-theme) lists the names. |
| `login-theme.waivers[].mode` | none | The other half of the target, `"light"` or `"dark"`. |

```toml
[[login-theme.waivers]]
rule = "login-contrast"
pair = "footer-link"
mode = "dark"
reason = "The realm has no footer links, so no page shows them."
```

A waiver covers the pair in every login theme of the repository. To leave out one theme, exclude its
directory with `[[login-theme.exclude]]`.

## `models`

[`baukit models coverage`](cli.md) reads this section. `baukit check` reports unknown keys in it and nothing
else. It takes the [shared settings](#settings-that-checks-share) and these:

| Key | Default | What it does |
| --- | --- | --- |
| `models.waivers[].model` | none | The target for `trace-coverage`, the name of a directory under `models/`. |
| `models.waivers[].event` | none | Limits the waiver to one event of that model. Without it the waiver accepts a model without any trace. |

```toml
[[models.waivers]]
rule = "trace-coverage"
model = "Payment"
event = "Refund"
reason = "The refund endpoint is not built yet."
```

## `maintenance`

| Key | Default | What it does |
| --- | --- | --- |
| `maintenance.unpurged-tables.<table>` | none | The reason why expired rows of a table stay. An entry without a reason, or one the check does not need, is a finding. |

```toml
[maintenance.unpurged-tables]
invoices = "Tax law asks for ten years."
```

## `data-inventory`

| Key | Default | What it does |
| --- | --- | --- |
| `data-inventory.global-keys.<table>` | none | The reason why a synced table may have a unique key without the column that names the owner, `owner_id` or `user_id`. An entry without a reason, or one the check does not need, is a finding. |

```toml
[data-inventory.global-keys]
invoices = "The server creates every ID, and no route takes one from a client."
```

## `test-programs`

| Key | Default | What it does |
| --- | --- | --- |
| `test-programs.port-sets.<path>` | none | The reason why the test program with this first file implements `ApiPorts` more than once. An entry without a reason, or one for a program with a single port set, is a finding. |

```toml
[test-programs.port-sets]
"backend/tests/main.rs" = "The second set tests the router with a store type that no enum can hold."
```

A file under `src/` or `tests/` that nothing compiles needs a `mod` line, or you delete it. Test data written in
Rust passes once it lies in a folder of its own that the test names, for example
`compile_fail("tests/ui/*.rs")`. A file under `src/` that only the build script reads passes once a string in
the script names it from `src/` on, for example `"src/schema.rs"`.

## `security`

| Key | Default | What it does |
| --- | --- | --- |
| `security.env-secrets.<path>` | none | The reason why a manifest passes secrets through the environment. An entry without a reason, or one for a manifest that passes none, is a finding. |

```toml
[security.env-secrets]
"deploy/jobs/import.yaml" = "The vendor image reads its key only from the environment."
```

## `observability`, `runbooks` and `operability`

These checks read `[observability]`. Without the section `observability` prints a note, and it fails when the
repository emits metrics.

| Key | Default | What it does |
| --- | --- | --- |
| `observability.dashboards` | `[]` | Dashboard JSON files, or directories that hold them. |
| `observability.rules` | `[]` | Files with alert and recording rules, or directories that hold them. |
| `observability.sources` | `[]` | Directories whose Rust code emits metrics. An empty list reads every Rust file. |
| `observability.metrics` | `[]` | Files that list further metrics, in the format of `check-metric-names.py --allowlist`. |
| `observability.datasource-uids` | `[]` | Datasource uids that a dashboard may name instead of a variable. It also holds for the packs. |
| `observability.metric-prefix` | none | The prefix that every metric from `sources` needs. |
| `observability.runbooks` | none | The directory with one `<slug>.md` per alert. |
| `observability.runbook-rules` | `[]` | Rule files that are not PromQL, such as Loki rules, whose alerts need runbooks. |
| `observability.packs[].dashboards` | `[]` | As above, for a pack that is checked against its own metrics only. |
| `observability.packs[].rules` | `[]` | As above, for the pack. |
| `observability.packs[].metrics` | `[]` | As above, for the pack. |
| `observability.packs[].catalog` | `true` | Whether the pack may use the metrics of baukit. |
| `observability.packs[].runbooks` | none | As above, for the pack. |
| `observability.packs[].runbook-rules` | `[]` | As above, for the pack. |

```toml
[observability]
dashboards = ["deploy/observability/dashboards"]
rules = ["deploy/observability/rules"]
sources = ["backend/crates"]
metric-prefix = "shop_"
runbooks = "docs/runbooks"

[[observability.packs]]
dashboards = ["deploy/postgres/dashboards"]
metrics = ["deploy/postgres/metrics.txt"]
catalog = false
```

## `docs`

The check runs only in a product, which has a `baukit.toml`.

| Key | Default | What it does |
| --- | --- | --- |
| `docs.max-lines` | `400` | The most lines of a doc. A value above the default needs `max-lines-reason`. |
| `docs.max-lines-reason` | none | Why the limit is higher. The check prints it as a note. Without it the raise is a finding and has no effect. A reason without a raise is a finding too. |
| `docs.waivers[].path` | required | The file that the finding names. |
| `docs.waivers[].kind` | required | The kind of the finding: `unindexed`, `adr`, `plan`, `plan-reference`, `tracker`, `status-log`, `stale-version`, `length`, `home-path` or `threat-model-todo`. |
| `docs.waivers[].reason` | none | Why the finding is accepted. A waiver without one is a finding and waives nothing. |

A waiver that matches no finding is a finding too.

```toml
[docs]
max-lines = 600
max-lines-reason = "The API reference is one long page."

[[docs.waivers]]
path = "docs/api/events.md"
kind = "unindexed"
reason = "Read by the event schema generator, not by people."
```

## `mutants`

| Key | Default | What it does |
| --- | --- | --- |
| `mutants.max-excludes` | `0` | How many `exclude_re` and `exclude_globs` entries the cargo-mutants configs may hold together. |

```toml
[mutants]
max-excludes = 2
```

## `policy`

`baukit policy check` reads the same section.

| Key | Default | What it does |
| --- | --- | --- |
| `policy.sibling-values` | `[]` | Top-level keys of `deploy/values.yaml` that belong to another chart than `baukit-app`. |
| `policy.non-tenant-namespaces` | `[]` | Namespaces in `deploy/gitops` that are no tenants. The tenant policies skip them with a note. |

```toml
[policy]
sibling-values = ["suite"]
non-tenant-namespaces = ["devices"]
```

## `localization`

Without `[localization]` the check does nothing. When configured, it checks leaf-key parity, non-empty values,
interpolation placeholders, and untranslated multi-word strings across JSON catalogs. A catalog file that only
one of the two languages has is a finding.

Plural keys follow the suffixes of i18next: `_zero`, `_one`, `_two`, `_few`, `_many` and `_other`, for ordinal
numbers behind `_ordinal`. Keys that share a base are one plural message when a locale has `_other` and at least
one more form.

- Each locale, the reference included, needs exactly the forms that the CLDR plural rules give its language.
  Spanish needs `item_many` beside `item_one` and `item_other`. Japanese has only `item_other`, and `item_one` is
  a finding there.
- `_zero` for cardinal numbers is allowed in every language, because i18next reads it for a count of 0. When the
  reference has it, every locale needs it.
- A form has the placeholders of the same form or of `_other` in the reference. With `One new file` and
  `{{count}} new files`, a German `_one` may show the number or leave it out.
- In a language whose `_one` also stands for a whole number above 1, such as 21 in Russian, `_one` has the
  placeholders of `_other`. A `_one` without the number would show "one file" for 21 files.
- A form that the reference lacks compares its text with the `_other` form of the reference.
- A key such as `step_one` without `step_other` is a plain key.

| Key | Default | What it does |
| --- | --- | --- |
| `localization.reference` | `"en"` | Reference locale whose keys and placeholders other locales must match. |
| `localization.locales` | `[]` | Locales to validate, including the reference locale. |
| `localization.catalogs` | `[]` | Repository-relative glob patterns containing `{locale}`, also more than once. |
| `localization.allowed-identical` | `[]` | Exact values or dotted keys allowed to remain identical to the reference locale. |

```toml
[localization]
reference = "en"
locales = ["en", "de", "es"]
catalogs = ["web/src/i18n/locales/{locale}/*.json"]
allowed-identical = ["Brand"]
```

## Settings in `baukit.toml`

Some checks also read the product manifest. The [manifest reference](manifest.md) has the defaults and the
rules for each key.

| Setting | Check | What it changes |
| --- | --- | --- |
| `[proofs.caps]` | `proofs` | How many proofs of each kind a product may hold. A higher number needs `reason`. |
| `[release] live` | `docs`, `data-inventory` | `true` turns on the findings that only matter once users are on the product. |
| `[quality] docs_policy` | `docs` | `"enforce"` adds the check to the gate and to CI. |

## Reference

- [The baukit CLI](cli.md#baukit-check)
- [Quality gates](quality-gates.md)
- [`baukit.toml` reference](manifest.md)
- [`lint/README.md`](../../lint/README.md)
