# Use the baukit CLI

This page is the reference for every `baukit` subcommand and flag. Read it when you scaffold a
product, check one, regenerate a derived file, or need to know what a `baukit check` rule
enforces. The clap definitions in `cli/src/main.rs` are the source, and
`cli/tests/docs_reference.rs` fails when a subcommand, flag or rule is missing here.

## Install

The CLI is not on crates.io. Install it from the release tag that matches the product's
`template_version`, so its embedded templates and dependency versions agree:

```sh
cargo install --git https://github.com/PatrickKoss/baukit --tag vX.Y.Z --locked baukit-cli
baukit --version
```

`baukit --version` prints the template version compiled into the binary. Inside the baukit
checkout you can run the CLI without installing it:

```sh
cargo run --manifest-path cli/Cargo.toml --bin baukit -- doctor
```

## Subcommands

| Command | Does |
| --- | --- |
| `baukit new NAME` | Renders a new product from the templates. |
| `baukit doctor` | Validates the product in the current directory against its `baukit.toml`. |
| `baukit generate dockerfile` | Renders `backend/Dockerfile` from `[backend.image]` and the web image files from `[web.image]`. |
| `baukit generate openapi-client` | Writes TypeScript declarations for every `openapi.consumers` entry. |
| `baukit generate flags` | Writes the Rust `FlagKey` constants, the TypeScript `FlagKey` type and `FLAG_DEFAULTS`, and the flagd flag file from `flags.toml`. `--check` fails when a committed file differs. |
| `baukit generate gitops` | Adds the GitOps overlays and release workflows a product is missing. |
| `baukit generate scaffolds` | Adds `models/README.md` and `compliance/controls.toml` when they are missing. |
| `baukit generate release-age-excludes` | Prints the pnpm `minimumReleaseAgeExclude` blocks for a fresh `@baukit/*` pin. |
| `baukit check [RULE...]` | Runs the shared code rules. |
| `baukit policy check` | Runs the Kyverno policies offline over the product's chart renders and GitOps overlays. |
| `baukit release check` | Asks the registry for the digests the GitOps overlays pin and compares the Baukit version of the product images with the chart. See [`baukit release check`](#baukit-release-check). |
| `baukit compliance oscal` | Renders `compliance/oscal/component-definition.json` from `compliance/controls.toml`. |
| `baukit compliance render` | Writes the TOM document, control matrix, ASVS checklist, OSCAL JSON and the documents from `data-inventory.toml`. See [Compliance](compliance.md). |
| `baukit compliance inventory init` | Writes an unclassified `data-inventory.toml` with every migrated table and column. Refuses to overwrite one. See [Compliance](compliance.md). |
| `baukit evidence --release TAG` | Collects SBOMs, VEX, provenance, the gate summary, policy reports, signed restore drill records and the control matrix into one archive signed with the product cosign key. Flags: `--root`, `--out`, `--repo`, `--attestations`, `--gate-dir`, `--policy-reports`, `--restore-drills`, `--key`, `--public-key`, `--signing-config`, `--allow-missing`. See [Compliance](compliance.md#collect-the-evidence-of-a-release). |
| `baukit models check [NAME...]` | Model-checks every TLA+ model under `models/`. |
| `baukit models trace` | Checks the golden traces, or with `--collect DIR` the traces every process of a run wrote under `DIR`. |
| `baukit models verify` | Runs the paired tests of `models/verify.toml` and checks that the traces the code writes follow the models. See [`baukit models verify`](#baukit-models-verify). |
| `baukit models coverage DIR` | Names every model and trace event without a line in the traces a test run wrote under `DIR`. See [`baukit models coverage`](#baukit-models-coverage). |
| `baukit models stale` | Lists the commits since each model's `Synced:` sha that touched the code it guards. See [`baukit models stale`](#baukit-models-stale). |
| `baukit keys new FILE` | Puts a new root key into a SOPS file and moves the current one to `previous`. See [`baukit keys`](#baukit-keys). |
| `baukit keys status FILE` | Shows the age of the root keys and whether the previous one may go. |
| `baukit observe alerts\|query\|runbook\|trace\|triage` | Read-only, redacted queries against Alertmanager, Prometheus, Loki and Tempo, driven by the runbooks' `triage` blocks. See [`baukit observe`](#baukit-observe). |
| `baukit architecture` | Renders `docs/architecture.md` from the product's files. See [`baukit architecture`](#baukit-architecture). |
| `baukit platform architecture` | Maps which app calls which app, platform part and vendor, from the manifests of a GitOps repository. See [`baukit platform architecture`](#baukit-platform-architecture). |
| `baukit platform observe` | Reads from the Prometheus of a cluster which calls were seen and compares them with that map. See [`baukit platform observe`](#baukit-platform-observe). |

`new`, `doctor`, `generate`, `release`, `compliance`, `evidence` and `keys` exit 0 on success and 1 on any error. `check` and
`policy check` have their own exit codes, listed below. `models check` exits 1 on a wrong verdict,
`models trace` and `models verify` on a rejected trace, and `models coverage` on a gap; all four exit 2 when
they cannot run. `platform architecture` exits 1 when `--check` finds a stale file and 2 when it cannot run.
`platform observe` exits 0 whatever the comparison finds, and 1 when it cannot run. The
[models README](../../models/README.md#collecting-traces-from-several-processes) has the merge and split rules.

## `baukit new`

```sh
baukit new NAME [--backend] [--worker] [--mobile] [--web] [--pwa] [--mcp] [--platform]
  [--auth oidc|clerk|workos] [--dir DIR] [--force] [--into-existing] [--dry-run] [--skip-lockfiles]
  [--baukit-path PATH] [--port-offset N] [--quality standard|strict]
```

`NAME` is lowercase kebab-case: 1 to 41 ASCII letters, digits and single hyphens, starting with
a letter. The limit keeps generated Kubernetes Service names under 63 characters.

| Flag | Default | Effect |
| --- | --- | --- |
| `--backend` | off | Rust backend workspace under `backend/`. |
| `--worker` | off | Durable PostgreSQL worker in the backend workspace. Needs `--backend`. |
| `--mobile` | off | Expo React Native app under `mobile/`. |
| `--web` | off | Vite React app under `web/`. |
| `--pwa` | off | Service worker build for the web app, or for the Expo web export without `--web`. Needs `--mobile` or `--web`. |
| `--mcp` | off | Remote MCP server crate. Needs `--backend` and `--auth`. |
| `--platform` | off | Platform receiver and entitlement cache in the backend. Needs `--backend`. |
| `--auth` | none | `oidc`, `clerk` or `workos`. |
| `--dir` | `.` | Parent directory. The product lands in `DIR/NAME`. |
| `--force` | off | Writes into a non-empty destination. Adds missing files and reports differing ones as conflicts. |
| `--into-existing` | off | Renders straight into `--dir` instead of `DIR/NAME`, for an existing repository root. |
| `--dry-run` | off | Prints `add PATH` for each file the render would add and `differs PATH` for each existing file that differs from it, and writes nothing. |
| `--skip-lockfiles` | off | Skips the network-backed Cargo and pnpm lockfile resolution after rendering. |
| `--baukit-path` | unset | Depends on crates and packages in a local checkout's `rust/` directory instead of the registries. |
| `--port-offset` | `0` | Adds N to the generated local service ports and records it in `baukit.toml`. |
| `--quality` | `standard` | Selects the CI and local gate profile, `standard` or `strict`. |

At least one of `--backend`, `--mobile` and `--web` is required. With `--force` or
`--into-existing`, the CLI never overwrites a file whose content differs. It lists those files in
`baukit-conflicts.txt`, or `baukit-conflicts.1.txt` and so on when that name is taken, and exits 1.
When the destination already holds `baukit.toml`, the render uses that manifest's ports, auth,
gitops and CI settings and keeps the manifest unchanged.

[Scaffold a product](scaffolding.md) explains what each flag renders and how to re-render an
existing product.

## `baukit doctor`

`baukit doctor` takes no flags. Run it from the product root. It reads `baukit.toml`, runs every
check, prints `ok: ...` for each pass and `note: ...` for each warning, and ends with
`doctor: product is healthy`. On a failure it prints `doctor found N problem(s):` with one line
per problem and exits 1.

The checks run in this order, from `doctor_with_host` in `cli/src/doctor.rs`:

1. Declared paths. Every path under `[doctor]` is relative and has no `..`.
2. Expected files. Each template file the product's flavors, capabilities and profile expect
   exists, unless a `[doctor] waive` entry covers it.
3. Quality settings. `quality.full_stack_e2e` has its script, `backend_coverage_lines` is 1 to 100,
   and the `[auth]` names are valid.
4. Gate steps. Gate settings are valid and, in a strict product, `scripts/quality-gate.sh
   --list-steps` lists every template step for the declared capabilities.
5. Emulator ports. Prints the Android emulator ports and block the settings take.
6. OpenAPI compatibility. `webkit_repeats` is above 0, and `openapi_compatibility` other than
   `off` has the strict profile and a backend.
7. Critical paths. Each `quality.critical_paths` entry is an existing `e2e/tests/*.spec.ts` file
   under `web/`, and `quality.webkit_config` is an existing `e2e/*.config.ts` file there.
8. Capability combinations. PWA has web or mobile, platform and MCP have a backend, MCP has auth,
   and `capabilities.platform` matches the `[platform]` table.
9. Versions. `schema_version` and `template_version` match the CLI.
10. Auth provider. The provider in `capabilities.auth` matches backend config and frontend SDK
    wiring.
11. Identity. Analytics contexts, Expo config and backend config namespaces agree on the product
    name.
12. Ports. Compose mappings, defaults and loopback URLs match `[ports]` and `port_offset`.
13. Backend. OpenAPI files, backend wiring, migrations, the `job_outbox` migration for a worker,
    the Keycloak realm tools, platform wiring and remote MCP wiring.
14. PostgreSQL. `postgres.owner_create_role` has a backend and dedicated Postgres in every
    GitOps overlay.
15. GitOps. `deploy/gitops/base/chart-source.yaml` pins the chart at the template version.
16. Cargo workspaces. `cargo metadata --no-deps` parses each backend workspace.
17. Mobile. Expo dependencies, router configuration, the QA build flag and auth wiring. Prints
    notes for hardcoded suite schemes and pinned QA ports.
18. Web. Vite, TanStack Query, analytics and auth dependencies.
19. PWA. The service worker build of the app that serves it, and that `public/sw.js` or `src/sw.ts` does
    not call the removed `createFetchHandler`.
20. Baukit dependency. A path dependency resolves, a git tag is reachable over SSH, or every
    registry pin equals `[dependencies.baukit] version`.
21. Docker. Docker and BuildKit are available when the product builds images, with SSH forwarding
    for a git dependency.

### Waivers and source overrides

Doctor looks for wiring by content, so files can move. Point a check at a specific file with
`[doctor.sources]`, or waive an expected file the product covers another way with
`[doctor] waive`. A waived file prints `note: waived missing expected ... file`. Both are
described in the [`[doctor]` section of the manifest reference](manifest.md#doctor).

### Notes

A line that starts with `note: warning:` never fails doctor. One of them names each file under
`mobile/app` and `mobile/src` that still shows the template label `BAUKIT MOBILE`. Put the name of
your product there.

## `baukit generate`

All four run from the product root.

### `baukit generate dockerfile`

Renders `backend/Dockerfile` from `[backend.image]` in `baukit.toml`. With `--check` it leaves the
file alone and fails when the committed file is missing or differs from the render. Doctor runs
the same comparison. The output path is `doctor.backend_dockerfile`, or the directory of
`doctor.backend_manifest`. See [`[backend.image]`](manifest.md#backendimage).

A product with a Vite web app also gets `web/Dockerfile` and `web/Dockerfile.dockerignore`, and
`--check` covers both. See [`[web.image]`](manifest.md#webimage). The command fails when the
product has neither a backend nor a Vite web app.

### `baukit generate openapi-client`

Runs `openapi-typescript@7.13.0` on `openapi.schema` for each path in `openapi.consumers`. It needs
`corepack`, `pnpm` or `npx` on `PATH`, tried in that order. It fails when the product has no
backend or lists no consumers. `scripts/openapi-client.sh` in a generated product does the same
from the shell.

### `baukit generate gitops`

Adds the files a product without GitOps lacks: `deploy/gitops/**`,
`deploy/cosign-signing-config.json`, `.github/workflows/release.yml`,
`.github/workflows/promote.yml`, and the release, promote, signing and pin scripts under
`scripts/`. It renders them from `baukit.toml`, writes only missing files, and prints
`added PATH` or `kept PATH (differs from the template)`. It fails without a backend and when
`[gitops] released_by` is `"external"`. Run
`baukit check template-files --update` afterwards and follow `deploy/gitops/README.md`.
[Deploy a product](deploying.md) covers the rest.

### `baukit generate scaffolds`

Adds `models/README.md` and `compliance/controls.toml` to a product created before the templates had
them. It never changes an existing file, and prints `added PATH` or `kept PATH (differs from the template)`.

### `baukit generate release-age-excludes`

pnpm refuses a package for a day after its publish when `minimumReleaseAge` is set. This command
walks the product for pnpm apps, a directory with `pnpm-workspace.yaml` or `pnpm-lock.yaml`, and
prints for each one the `@baukit/*` packages it pins plus every `@baukit/*` package those pull in.
The entries name the version of the CLI, so run the CLI of the release you move to. The output is the
same before and after you bump the pins:

```text
# web/pnpm-workspace.yaml, until @baukit/*@0.31.0 is a day old
minimumReleaseAgeExclude:
  - '@baukit/api-runtime@0.31.0'
```

Paste each block into the named file and remove it once the release is a day old. It fails when
an app pins a newer `@baukit/*` version than the CLI's. It skips `fixtures`, `node_modules`, `target` and
`vendor` directories.

## `baukit keys`

```sh
baukit keys new FILE [--base REV] [--drop-previous]
baukit keys status FILE [--base REV] [--backup-retention-days N]
```

`FILE` is a SOPS file with age recipients, such as `deploy/gitops/testing/runtime-secret.enc.yaml`. It holds one
Secret whose name ends in `-data-keys`, with `current` and `previous` under `stringData`.
[The runbook](../runbooks/app/root-key.md) says when to use the commands and what follows the merge.

`new` makes 32 random bytes, moves the current root key to `previous` and encrypts the file again for the same
recipients. It needs `sops` on `PATH` and the private age key, because SOPS opens the file to move a value.
SOPS then encrypts every value again, so the whole file changes in the diff. The keys pass between the two
programs through pipes. They are in no argument, no output and no plaintext file. The file changes in one rename,
so a run that was killed leaves the old version.

`new` compares the current root key with the file on the deployed branch. If that branch has another key or none,
the command changes nothing, says so and exits 0. You can run it again at any time before the merge.
It also refuses to push out a previous key that differs from the current one, unless you pass `--drop-previous`.

`status` reads only what SOPS leaves readable and git, so it needs no private key. The age comes from the
annotation `baukit.dev/root-key-created` that `new` writes. For a key made by hand, it gives the date
since when the encrypted value is on the branch, so the key is at least that old. The previous key may go when
every backup from before the merge, plus one day for the rewrap, has expired. The merge date is the commit date
in git.

| Flag | Default | Effect |
| --- | --- | --- |
| `--base` | `origin/HEAD`, else `origin/main` or `origin/master` | The deployed branch, as of the last `git fetch`. |
| `--drop-previous` | off | Lets `new` push out a previous key that differs from the current one. |
| `--backup-retention-days` | none | Lets `status` give the date from which the previous key may go. |

## `baukit observe`

`baukit observe` reads Alertmanager, Prometheus, Loki and Tempo and never writes to them. Every
request is a GET against a query or listing endpoint. It runs `curl`, so `curl` must be on `PATH`.

| Command | Does |
| --- | --- |
| `baukit observe alerts` | Lists the active alerts. |
| `baukit observe runbook ALERT` | Prints the runbook whose `# ALERT` title matches. |
| `baukit observe query --template ID --set service=api` | Runs the triage block `id=ID`, filling its placeholders from `--set`. |
| `baukit observe trace ID` | Summarizes a Tempo trace: spans, error spans and services. |
| `baukit observe triage --alert ALERT` | Runs every triage block of the alert's runbook. |
| `baukit observe triage --payload FILE` | The same for each alert of an Alertmanager webhook body; `-` reads stdin. |

A runbook block runs only when its info string carries `triage` and an id, such as
```` ```promql triage id=retry-rate expect="> 1" ````. Triage fills `<service>`, `<environment>`
and `<namespace>` from the alert labels and `<window>` from `--window` (default `15m`, at most
`24h`). It skips a block with a placeholder it has no value for, and ignores a label value that
is not a plain identifier, so a payload cannot inject query text. `expect` compares the first
sample and prints `met` or `not met`. PromQL runs as an instant query and keeps 50 series; LogQL
runs over the window and returns at most 100 lines.

Output and the evidence log are redacted: emails, bearer tokens, JWTs, API keys, cookies and the
user, subject, owner, tenant and device id fields. `--raw` prints unredacted results and works
only on an interactive terminal. Each query appends one NDJSON record to `--evidence` (default
`.observe/evidence.ndjson`) with the query, the time range, the SHA-256 of the redacted result and
its first lines.

| Flag | Default |
| --- | --- |
| `--runbooks DIR` | `docs/runbooks`, repeatable |
| `--alertmanager-url` | `$BAUKIT_ALERTMANAGER_URL`, else `http://127.0.0.1:9093` |
| `--prometheus-url` | `$BAUKIT_PROMETHEUS_URL`, else `http://127.0.0.1:9090` |
| `--loki-url` | `$BAUKIT_LOKI_URL`, else `http://127.0.0.1:3100` |
| `--tempo-url` | `$BAUKIT_TEMPO_URL`, else `http://127.0.0.1:3200` |

## `baukit check`

```sh
baukit check [RULE...] [--root DIR] [--verbose] [--fix] [--update]
```

With no rule it runs all of them, in the order below. It prints one line per finding,
`rule: path[:line]: message`, then a summary line per rule. Lines marked `note:` never fail.

| Exit code | Meaning |
| --- | --- |
| 0 | No findings. |
| 1 | At least one finding. |
| 2 | Usage or config error, such as an unknown rule, an invalid `baukit-check.toml`, or a missing tool. |

| Flag | Effect |
| --- | --- |
| `--root` | Directory to check. Default `.`. |
| `--verbose` | Also prints hint-level `patterns` matches, and for each entry of `models/protocols.toml` every function that writes its table. |
| `--fix` | `agent-docs` writes the managed `CLAUDE.md` block and the `AGENTS.md` symlink. |
| `--update` | `suppressions` lowers the maxima in `baukit-check.toml` to the current counts. `template-files` rewrites the recorded hashes. `security-txt` sets `Expires` 364 days from today in every `security.txt`, the backend and web copies alike. |

### Rules

| Rule | Fails when |
| --- | --- |
| `lints` | A Cargo workspace lacks the `lint/rust/lints.toml` baseline or the `clippy.toml` from `lint/rust/`, a member skips `[lints] workspace = true`, or an eslint config does not import `@baukit/eslint-config`. |
| `localization` | Configured JSON translation catalogs under `[localization]` have missing or extra leaf keys, empty values, mismatched placeholders, or untranslated multi-word strings. |
| `file-size` | A Rust file passes 1000 lines or a TS or TSX file passes 500. Tests and generated files are exempt. |
| `portable-paths` | A path component is a reserved Windows device name (`CON`, `PRN`, `AUX`, `NUL`, `COM1` to `COM9`, `LPT1` to `LPT9`) before its first dot in any case, ends in a space or a dot, or holds one of `<>:"\|?*` or a control character. Windows and go-git, which Flux uses, refuse to check out such a path. |
| `suppressions` | A suppression has no reason, `@ts-ignore` appears, a count passes its `[suppressions.max]`, or a bulk suppression exists. Needs `ruff` for `# noqa` in Python files. |
| `patterns` | An error-level ast-grep rule from `lint/ast-grep/` matches, or an entry in `baukit-check.toml` has no reason or is not needed. `[patterns.adapter-crates]` maps a crate under `backend/crates/` that holds an adapter, such as a bank or protocol client, to the reason, and `rust-ambient-time-rng` skips it. `[patterns.global-tables]` maps a table without an owner to the reason, and `rust-sql-unscoped-by-id` skips it. `rust-ambient-time-rng` covers only the crates under `backend/crates/`, so fakes and test servers elsewhere stay outside it. The CLI embeds ast-grep 0.51.1. `js-skip-waiting` and `ts-skip-waiting` read service workers and pages, also plain JavaScript under `public/`, and reject a `skipWaiting()` call outside a `message` listener. `rust-sql-limited-lock-in-subquery` also reads `.sql` files. It rejects an `UPDATE` or `DELETE` that picks its batch with a limited, locking `SELECT` inside `IN (...)`, because PostgreSQL may run that once per row. |
| `operability` | An `ob-` ast-grep rule matches (log format, adapter and service spans, spawn spans, sleep loops, metric labels, secret log fields), or a product metric is missing from the `[observability]` metrics lists. See `lint/README.md`. |
| `agent-docs` | `CLAUDE.md` lacks exactly one managed block equal to `lint/agent-rules.md`; `AGENTS.md` is not a symlink to `CLAUDE.md`; `CLAUDE.md` names a skill that `.claude/skills` or `.agents/skills` lacks; a link in `CLAUDE.md`, or a symlink under `.claude/` or `.agents/`, leaves the repository. A name counts as a skill when it stands in backticks and is a `baukit-*` skill or has the word `skill` after it. |
| `docs` | A product doc breaks a rule of [product docs](#product-docs). Without `baukit.toml` it prints a note and passes, so it checks products and not the baukit repository. |
| `observability` | A dashboard or rule from `[observability]` in `baukit-check.toml` names an unknown metric or breaks a naming rule, or a dashboard panel charts a quantile of a histogram with trace exemplars without `"exemplar": true` on a target. Without that table it prints a note and passes. |
| `runbooks` | An alert in the `[observability]` rules or `runbook-rules` has no `runbook_url`, or its `RUNBOOK_BASE_URL/<slug>` has no `<slug>.md` in `runbooks`; a runbook lacks one of `## Meaning`, `## Impact`, `## First checks`, `## Fix` and `## Escalation`, or has no `triage` block; a `promql` or `logql` block has unbalanced brackets or an open string, a `logql` block has no stream selector, or a triage block has no `id`, repeats an id, has an `expect` that is not an operator and a number, or uses a placeholder other than `<service>`, `<environment>`, `<namespace>` and `<window>`. Every finding is an error. Without `runbooks` set it passes. |
| `flags` | `flags.toml` declares a key twice, a key that is not lower case letters, digits, `-` and `.`, a default or `value` that does not fit its `type`, or a flag without an owner or description; a `release` or `experiment` flag has no `expires`; a `release` flag is past its `expires` date (an expired flag of another kind is a note); code calls `useFlag`, `evaluate`, `flag` or `FlagKey::new` with a key `flags.toml` lacks; a declared flag has no such call and no use of its generated constant; or a generated file differs from `baukit generate flags`. Without `flags.toml` it passes. |
| `mutants` | An `exclude_re` or `exclude_globs` entry in a `.cargo/mutants.toml` has no `# reason` comment on its line or the line above, a config does not parse, or the entries across all configs pass `[mutants] max-excludes` in `baukit-check.toml`, which only goes down. A Cargo workspace without any `.cargo/mutants.toml`, or a pnpm workspace without a `stryker.config.json`, is a note. Files under `templates/` are skipped. |
| `snapshots` | A `.snap` file passes 200 lines or holds an ISO timestamp or a UUID that is not redacted, a test that imports a component renderer (`@testing-library/react`, `@testing-library/react-native`, `react-test-renderer` and similar) calls `toMatchSnapshot()`, or a `package.json` script runs `jest` without `--ci`, which writes a missing snapshot instead of failing. |
| `template-files` | A file listed in `.baukit/template-files.toml` no longer has its recorded SHA-256. When `template_version` in `baukit.toml` equals the CLI's, it also renders the template-owned files: one missing on disk is an error, and a tracked one that differs from the render is an error. Without the manifest it prints a note and passes. |
| `proofs` | A proof breaks the [header grammar](../verification.md#proof-headers), a `Guards:` or `Mutant:` line no longer matches the code, a Kani harness does not call a function it guards (directly or through a helper in the same file), a Verus twin has no equivalence proof, a TLA+ model has no header or an `Omits:` line without a reason or a real function, or Kani harnesses exist and no script or workflow runs `cargo kani`. A product also fails above 8 Kani harnesses, 2 Verus twins, 6 fuzz targets or 2 TLA+ models. |
| `protocols` | Processes or browser tabs coordinate through a table, a web lock or a `BroadcastChannel` that `models/protocols.toml` does not list, or an entry there is wrong. See [Protocols](#protocols). |
| `overflow` | A release build does not stop on an integer overflow: a Cargo workspace lacks `overflow-checks = true` under `[profile.release]`, or something turns the setting off. See [Overflow](#overflow). |
| `login-theme` | A text of a Keycloak login theme has less contrast than 4.5:1 in light or in dark, or the check cannot work out its color. See [Login theme](#login-theme). |
| `fuzz-lockfile` | A strict product with `backend/fuzz/Cargo.toml` tracks `backend/fuzz/Cargo.lock` in git. |
| `web-image-inputs` | In a product with `capabilities.web = true` and `web/Dockerfile`, a TypeScript or JavaScript file under `web/` that `pnpm build` reads imports a relative path outside `web/` that is not copied into the web image. Reads TypeScript and JavaScript only; does not see CSS or files read at run time through `node:fs`. |
| `job-write-fence` | A backend under `backend/crates/` opens writes with `begin_fenced_write`, has its own `JobHandler`, and never calls `SystemWrites::new` or `with_system_writes`. Each such write of a job then fails at run time with `NoWriteFence`. One call anywhere in the backend is enough, so the check does not see a second worker without it. |
| `test-programs` | Prints a note for a crate with more than ten integration test programs: `[[test]]` targets, plus `tests/*.rs` and `tests/*/main.rs` when Cargo discovers them. Each one links the crate and its dependencies again. Declare the files as modules of one `tests/main.rs`. A note does not fail the check. Fails on a `.rs` file under a crate's `tests/`, or under the `tests/` directory a `[[test]]` path points into, that Cargo never compiles: it is no target, and no `mod`, `#[path]` or `include!` in compiled code of the repository names it. A `mod` behind any `#[cfg]` counts. A file directly under `tests/` needs the `mod` line only when Cargo does not discover it, as with `autotests = false`; a file further down always needs it. The check skips a crate inside `tests/`, and a folder without compiled files that the code names as a path, such as `compile_fail("tests/ui/*.rs")`, `include_str!("samples/a.rs")` or `.join("fixtures")`. Fails in the same way on a `.rs` file under a crate's `src/` that no target reaches. There it accepts a file that `include_str!` or `include_bytes!` names, and one that a string in the build script names, such as `"src/schema.rs"`, or `"src/queries"` for a folder without compiled files. A generated file needs a `mod` or an `include!` like any other. Fails on a test program that implements the generated `ApiPorts` trait more than once, because the compiler checks every route again for each port set. `[test-programs.port-sets]` accepts one with a reason. |
| `security` | Production wiring skips a control. See below. |
| `security-txt` | A `security.txt` lacks `Contact` or `Expires`, `Expires` has passed, is within 30 days or is more than a year ahead, a product with a backend, web app or PWA has none, or the API copy misses a `Canonical` for an API host. `--update` renews `Expires`. See [secure a product](security.md#vulnerability-disclosure). |
| `policy` | `baukit policy check` reports a `FAIL` or `ERROR` line, each one a finding. Without `deploy/values.yaml` and without an overlay under `deploy/gitops/` it prints a note and passes. Whatever the check leaves out is a note too (see `baukit policy check` below). It uses the Baukit checkout in `$BAUKIT_ROOT`, or else the one the CLI was built from, and exits 2 when `helm`, `kustomize` or `kyverno` is not on `PATH`. |
| `compliance` | `compliance/controls.toml` is malformed, maps a control to an undeclared framework, or has an `enforced_by` entry that does not resolve: a `step` that neither `scripts/ci-gate.sh` nor `scripts/quality-gate.sh` defines as `step_<name>()`, a `file` that does not exist, or a `test` file that defines no `fn`, `def` or quoted test with that `name`. It also fails when the committed OSCAL file is missing or stale. Without a catalog it passes. See [the control catalog](#the-control-catalog). |
| `data-inventory` | `data-inventory.toml` misses a migrated column, names one no migration creates, leaves a personal table without erasure or export, gives a column an unknown `class`, leaves a `confidential-prototype` column without `read_audit`, names a delete text or route the product lacks, misses an egress destination, lacks a `[reports]` entry for the error reports of an app, sets an `account_deletion_url` that no user reaches, or is `live` without a production link of its own; a synced table has a unique key without `owner_id`; a migration uses a statement the reader does not follow; an egress client has a name that is not a string literal; a vendor SDK, an allowed browser origin or a vendor webhook has no entry; or `mobile/privacy-manifest.json` is stale. See [Compliance](compliance.md). |
| `maintenance` | A migration creates a table whose rows expire, and no code under `backend/` purges it. It covers the tables of baukit crates, by name and columns, and synced tables, those with `revision`, `deleted_at` and `owner_id` or `user_id`. A synced table counts as purged when the backend calls `tombstone_purges` or `purge_tombstones` and builds a `TombstoneTable` for it, with the name as a literal, through a macro, or from a field such as `table.name`. The finding names the missing call. `[maintenance.unpurged-tables]` in `baukit-check.toml` keeps a table, with a reason; an entry without a reason or for a table that needs none is an error. It also fails when values under `deploy/` set `maintenance.enabled: true` and the `api` stage of the backend Dockerfile does not hold the program of `maintenance.command`, `/app/purge` by default. See [One run for every purge](jobs.md#one-run-for-every-purge). |
| `replay-redaction` | A `config/*.toml` file sets up `[replay]` capture, and its `redact_fields` list misses a column that `data-inventory.toml` classifies as personal or as a credential. Names compare without case, `_` or `-`, so `display_name` also covers `displayName`. |
| `continuity` | `baukit.toml` has `capabilities.backend = true` but no `[continuity]` table, or `[continuity]` lacks `rto` or `rpo`, has an unknown key, a duration without a unit of `s`, `m`, `h` or `d`, or an `rto` of zero. See [`[continuity]`](manifest.md#continuity). Without `baukit.toml` it passes. |
| `architecture` | `docs/architecture.md` is missing or differs from what `baukit architecture` renders. The message names the command to run. Without `baukit.toml` it passes. |
| `trace-build` | A `Dockerfile*` or a `.github/workflows/*.yml` sets `BAUKIT_TRACE_VALIDATION` to `1` or `true`. That arg builds the `trace-validation` feature, which refuses to start in staging and production. Compose files may set it. |
| `model-traces` | A `models/<Name>/<Name>Trace.tla` has no emitter, no test that writes its traces, or an `IsEvent("<event>")` in the spec names an event whose literal no emitter file holds. An emitter is a Rust file that calls `trace_event!`, `protocol_event!` or `TraceRecord::new(` and holds the literal `"<Name>"`, or a `*.test.ts` file that imports `@baukit/trace-validation`, calls `.emit(` and holds `'<Name>'` or `"<Name>"`. A test writes traces when it creates a `TraceRun`, or calls a function that does such as `ModelTrace::to_dir(`, and belongs to the emitter's crate or package or to a crate that depends on it. A Rust test belongs to a crate when it sits under the crate's `tests/`, or is a `[[test]]` target the crate declares, such as `path = "../../tests/flows.rs"`, or a module in that target's directory. An emitter argument is read as tokens, and a `const` string in the same file counts. An event an emitter sends that no `IsEvent` matches also fails. When `models/<Name>/<Name>.tla` exists, every action its `Next` names needs a trace-spec definition with `IsEvent(` that names it, directly or through the actions it is defined from, or a `\* trace: not observed (reason)` comment directly above its definition. A renamed event in code fails here before TLC runs. Without trace specs it passes. |

`security` reads Rust, YAML and TOML files and Dockerfiles. It reports:

- `axum::serve` without `into_make_service_with_connect_info`, because the IP rate limiter then
  cannot see the client address.
- `.merge(x)` in a crate whose directory ends in `-bin` where `x` is not a call to
  `rate_limited(`, `protect_routes(` or `baukit_ratelimit::layers(`. The first two count under any
  path, such as `crate::rate_limits::rate_limited(`, and through the file's `use` items, renames
  included. A `use` that binds `rate_limited` to another function does not count. `x` may also
  be a call to a function defined in the same file whose tail expression is one such call, for
  example `fn limited(router: Router) -> Router { rate_limited(router, &limits) }`. After such a
  call only `.layer(`, `.route_layer(` and `.with_state(` may follow, because a route added with
  `.route(`, `.nest(` or `.merge(` would lie outside the limiter. `baukit doctor` accepts the same
  forms for the MCP router.
- `opsService.type` in YAML set to anything but `ClusterIP`.
- A CORS origin that is `null`. A CORS origin is a string under a key such as `allowedOrigins`,
  `cors_allowed_origins` or `publicApiOrigin`. A bare `origin` key does not count, and YAML files
  with a top-level `openapi`, `swagger` or `$schema` key are not checked for origins.
- A CORS origin that does not start with `https://`, unless the file path contains `local`.
  `http://localhost`, `http://127.0.0.1` and `http://[::1]`, with any port, also pass in compose
  files, CI workflows and `e2e` directories.
- A login that the migrations give rights on every table, with `ON ALL TABLES` or default privileges, and
  that keeps `INSERT`, `UPDATE` or `DELETE` on `_sqlx_migrations`, `UPDATE` on all of
  `baukit_audit_entries` or `consent_records`, or `DELETE` on `baukit_audit_heads`. The same goes for
  `INSERT`, `UPDATE`, `DELETE` and `TRUNCATE` on the five tables of the audit archive. Only a grant that names such a
  table may give the login of the archive job the rights that the job needs. The rule replays the
  migrations in order, so a table created after the default privileges needs its own `REVOKE`. The message
  has the statement. Migrations without grants pass.
- A TimescaleDB hypertable or continuous aggregate with a policy whose owner is a role that a migration
  created with `NOLOGIN`. TimescaleDB starts no job for such an owner. A table created with
  `WITH (tsdb.hypertable)` has a columnstore policy unless it sets `tsdb.columnstore=false`. It passes once a
  migration gives the table or the role a login, or removes the policy and adds its job with `add_job` as a
  role that may log in. The rule replays the migrations and says nothing about a role that another file
  creates, a table that belongs to such a role through `SET ROLE`, or a table name that a `DO` block puts
  together.
- A manifest that passes a secret through the environment, mounts one with `subPath`, projects a
  ServiceAccount token without an audience or for more than an hour, or holds a database URL without
  `sslmode=verify-full`.
- A Dockerfile that runs `cargo --manifest-path` where Cargo does not read the `.cargo/config.toml` next
  to that manifest.
- A product with sign-in that does not call `assert_cross_tenant_denied`,
  `assert_auth_negative_suite` and `assert_subject_erased`.

[Secure a product](security.md#secrets-tokens-and-database-urls-in-manifests) describes the last three
and their exceptions.

For CORS origins, the rule splits JSON arrays and comma-separated lists and judges each origin, and it resolves
`${VAR:-default}` to its default. Test code is skipped: `tests.rs`, `*_tests.rs`, `tests`,
`benches`, `examples`, `e2e`, `baukit-test` and `*-test-support` directories, and everything after
the first `#[cfg(test)]`.

### Overflow

Cargo leaves out the overflow checks of a release build, so `a + b` past the end of its type gives a
wrong number there and a panic in tests. `baukit check overflow` wants the panic in both. A handler
that overflows answers 500, a job fails its attempt, and `BaukitPanic` names the line.

| Rule | Finds |
| --- | --- |
| `overflow-release` | A workspace root `Cargo.toml`, or a package outside every workspace, without `overflow-checks = true` under `[profile.release]`. Cargo ignores profiles in other manifests. |
| `overflow-disabled` | `overflow-checks = false` in any profile, `[profile.<name>.package.<package>]` or `build-override` of a `Cargo.toml` or `.cargo/config.toml`; `-C overflow-checks=off` in rustflags; and `CARGO_PROFILE_<NAME>_OVERFLOW_CHECKS=false`. It reads Cargo configs, Dockerfiles, shell scripts, makefiles, `mise.toml` and YAML files. |

Code that wants another result says so: `wrapping_*` for a hash or a ring index, `checked_*` where
the caller can handle the failure, `saturating_*` for a limit. A waiver names a package, and `*`
stands for a whole workspace without a root package:

```toml
[[overflow.waivers]]
rule = "overflow-disabled"
package = "decoder"
reason = "its format defines wrapping sums, and it has no wrapping_add in this version"
```

### Login theme

`baukit check login-theme` reads each `login/theme.properties` whose theme builds on `keycloak.v2`. It
applies Keycloak's own colors and then the stylesheets of the theme as a browser does, and measures the
text of the page in light and in dark, at 360 and at 1280 pixels width. When a script of the theme takes
the mode from the application, it also measures each mode on a device set to the other one.

| Rule | Finds |
| --- | --- |
| `login-contrast` | A text with a contrast below 4.5:1, the minimum of WCAG 2.2 AA for normal text. Large text has to reach it too. |

The finding names the pair, the mode, both colors, the contrast and the line that sets the color. The pairs
are `page-heading`, `title`, `alert`, `label`, `required-mark`, `field`, `field-error`, `helper-text`,
`check-label`, `link`, `link-hover`, `primary-button`, `primary-button-hover`, `secondary-button`,
`footer-text` and `footer-link`.

- A color that the check cannot work out is a finding too. That covers color functions such as
  `oklch()`, `filter`, `@import`, selectors for a sibling and a stylesheet that does not exist. Write
  a plain color.
- A text on a picture is a note, because the picture decides the contrast. Look at it yourself.
- An attribute that a script sets, such as `data-error`, counts as absent. A note names it.
- A theme that does not lead back to `keycloak.v2` through its parents gets a note and no measurement.
- Colors that a script writes, and pages with templates of your own, are outside the check.

A browser draws text without a color of its own in white when the device is dark. A script that takes the
mode from the application therefore sets `document.documentElement.style.colorScheme` as well as the class.

The [settings page](check-settings.md#login-theme) shows a waiver.

### Protocols

A lease, a due-time claim or a lock between tabs is a protocol: its steps run at the same time in
several processes, so a test of one function does not show that it holds. `baukit check protocols`
finds them and wants each one in `models/protocols.toml` with a model and a test. A repository
without findings needs no such file.

| Rule | Finds |
| --- | --- |
| `proto-sql-lease` | An `UPDATE`, or an `INSERT` with `ON CONFLICT DO UPDATE`, that sets a lease column: `lease_*`, `locked_until`, `locked_by`, `claimed_until`, `claimed_by`, `claim_token`, `claim_expires_at`, `reserved_at`, `reserved_until` or `visible_at`, also behind a prefix such as `refresh_`. |
| `proto-sql-claim` | A statement with `SKIP LOCKED` whose `UPDATE` sets `due_at`, `next_*_at`, `run_after` or an attempt count. |
| `proto-sql-monotonic` | An `ON CONFLICT DO UPDATE ... WHERE` that compares a revision, version or sequence column with the new value by `<`, `<=`, `>` or `>=`. |
| `proto-sql-foreign-lease` | In a product, a statement that sets a lease column of a table a baukit crate owns, such as `job_outbox`. Call the crate's store instead. |
| `proto-ts-weblock` | `locks.request(...)` in TypeScript. |
| `proto-ts-broadcast` | `new BroadcastChannel(...)` in TypeScript. |
| `proto-register` | A wrong entry in `models/protocols.toml`. |

The first three rules give one finding per table. It names every function that writes the table, in
every crate and also in excluded files. The other code rules give one finding per function.

```toml
[[protocol]]
name = "export-lease"
table = "exports"
model = "ExportLease"
test = "backend/tests/exports.rs#two_workers_export_once"

[[protocol]]
name = "draft-lock"
functions = ["web/src/drafts.ts#save"]
tool = "fast-check"
reason = "one lock and one stored value, which the test runs in random orders"
test = "web/src/drafts.test.ts#two tabs keep the last draft"
```

- `table` is the table. `functions` lists steps as `path#function`, for browser code and for steps the
  check cannot find. An entry has one of them or both. Code outside every function is `path#module`.
- `model` names `models/<Name>/<Name>.tla`, or `<Directory>/<Name>` for a second spec in a directory. `baukit:<Name>`
  names a model that baukit ships, such as `baukit:Lease` for a [lease table](lease-tables.md). Without a model, `tool` is `fast-check`, `kani`, `loom`, `proptest`,
  `stateright` or `verus`, and `reason` says why there is no model.
- `test` is `path#name`: a Rust test function, or the title of a TypeScript test. An `#[ignore]` on it
  needs a reason. With `tool`, the file must use that tool.
- An entry is stale, and fails, when no function writes its table or a listed function is gone. Two
  entries for one table or function and names with a wildcard fail too.

`[protocols]` in `baukit-check.toml` holds the settings. `lease-columns = ["held_until"]` adds column names
to `proto-sql-lease`. `max-without-model` is how many entries may have no `model`, 0 by default. A higher
number needs `max-without-model-reason` next to it, and a number higher than needed is a finding. A waiver names a `table` for the first three rules, a `function` as
`path#function` for the others and a `protocol` for `proto-register`.

The check reads the production code of every crate, without tests and migrations. It reads string literals,
constants, `concat!`, `format!` with constants, `macro_rules!` that hold a string, the `sqlx::query!` macros,
and the `.sql` files that `include_str!` and `sqlx::query_file!` name. It does not see:

- a claim made with `INSERT` alone, a lock in Redis, an advisory lock, and a claim without a lease column
  whose `SELECT ... SKIP LOCKED` and `UPDATE` are two statements
- triggers, functions and other SQL in migrations
- a table name or column list that the code builds at run time, for example with `QueryBuilder::push`, and
  text joined by a function, such as `[A, B].concat()`
- a constant that another crate defines, SQL that a macro from another crate builds, and SQL in
  languages other than Rust
- a lock manager under a name that does not end in `locks`, and browser code in `.js` files
- a missing check after an `await`

Add such a protocol by hand with `functions`. Reviews have to look for the ones nobody added.

### Product docs

The `docs` rule reads Markdown at the repository root, in every `docs/` directory, directly in
`animations/` and under `openspec/`. It skips `upstream/` and `third_party/`. Each finding starts with its kind:

| Kind | Fails when |
| --- | --- |
| `unindexed` | A file under `docs/` has no link from `docs/README.md` or from a `README.md` index it links to. |
| `adr` | An ADR is missing from `docs/adr/README.md`, has a status outside the vocabulary, or lacks `## Enforced by` or `## History`. |
| `plan` | A file in `docs/plans/` has no link to an issue, or no `End: YYYY-MM-DD` line. The end date has passed or is more than 60 days away. Or every item is `[x]` or `[-]`, so the plan is done. |
| `plan-reference` | Code or a script names a file in `docs/plans/` outside a comment. |
| `tracker` | A file outside `docs/plans/` sits in a folder `archive`, `evidence`, `experiments`, `handover`, `playtests`, `reports` or `tickets`. Or its name ends in `adoption`, `audit`, `handoff`, `handover`, `plan`, `results` or `validation`, holds a date or `review-round`, or reads `baukit-*-upgrade`. Incidents, runbooks and ADRs may have such names, and so may `daily-`, `weekly-`, `monthly-` and `yearly-plan`. |
| `status-log` | The text tracks work: a table with a status column that says running, done or landed, a log with dated entries, milestone IDs in several headings, or several commit hashes. |
| `stale-version` | A file names a baukit version other than `template_version`. Plans, ADRs, incidents and changelogs may. |
| `length` | A file is longer than `max-lines`, 400 by default. Changelogs and `docs/architecture.md` may be. |
| `home-path` | A line names a Linux or macOS home directory path outside a URL. |
| `threat-model-todo` | `baukit.toml` sets `[release] live = true` and `docs/threat-model.md` still has a `TODO(owner)` outside a code span. |

Set another length limit in `baukit-check.toml`. A limit above 400 needs the reason:

```toml
[docs]
max-lines = 600
max-lines-reason = "The API reference is one long page."
```

### Docs waivers

A `docs` finding that is correct for the product goes in `baukit-check.toml` with the file, the
kind in parentheses in the finding, and a reason:

```toml
[[docs.waivers]]
path = "docs/api/events.md"
kind = "unindexed"
reason = "Read by the event schema generator, not by people."
```

A waiver without a reason, or with a blank one, is a finding and waives nothing. A waiver that
matches no finding is a finding too, so waivers go when the file does. An unknown `kind` is a
config error.

[Settings of `baukit check`](check-settings.md) lists every key of `baukit-check.toml` with its default, and
says what to do when a finding is false. `lint/README.md` documents every suppression key and the
bulk-suppression forms. The [quality gates guide](quality-gates.md) shows where the gate runs these rules.

### Fixes

- `baukit check agent-docs --fix` writes or replaces the managed block and creates the `AGENTS.md`
  symlink. It refuses when `AGENTS.md` is a regular file that differs from `CLAUDE.md`.
- `baukit check suppressions --update` lowers `[suppressions.max]`. It never raises a value.
- `baukit check template-files --update` rewrites the hashes after a deliberate upgrade, drops
  rows whose file is gone, and adds rows for template-owned files the product holds unchanged.
  A diverged template-owned file prints `template-owned but diverged, not tracked`.
  When the product's `template_version` equals the CLI's, it never records a hash that differs
  from the render: a tracked file that differs, or a rendered file that is missing, keeps its old
  row and fails with the file's name. Restore the file from the template and move product changes
  into a hook such as `scripts/quality-gate.local.sh`, or for a skill into a skill of your own with
  another name. A product on an older template version keeps
  the old behaviour: the check compares only the recorded hashes, `--update` records the files as
  they are, and both print a note that version pins and rendered files were not checked.
  A version pin is a line the template renders from its version, such as the baukit checkout tag
  in `scripts/quality-gate.sh`. The check renders the owned files at a second, made-up version and
  treats only the lines that change as pins, so a literal that happens to equal the release
  version, like a `Cargo.lock` fixture entry, is never a pin.

## `baukit release check`

```sh
baukit release check [--root DIR] [--baukit-root DIR] [--overlay NAME] [--between-releases]
                     [--registry-address HOST=ADDRESS]...
```

It renders the overlays under `deploy/gitops/`, or only the one `--overlay` names, and looks up every
image in the registry with `docker buildx imagetools`. `--baukit-root` and the tools work as in
`baukit policy check`. It fails when:

- the registry has no image with a pinned digest,
- a product image, named `<app>-<process>`, has no digest, the placeholder digest of the template, or
  no label `dev.baukit.version`,
- that label differs from the version of the `baukit-app` chart the overlay installs, or
- the registry cannot be reached or does not answer within a minute.

`baukit generate dockerfile` writes the label into every image that runs. An image without it comes
from an older Dockerfile. Generate the file again and release.

`--between-releases` is for hosted CI on a commit that is no release. There a registry that the runner
cannot reach skips the check and prints that it did. A missing pin and an image that is older than the
chart are printed too, because a Baukit upgrade changes the chart version before the next release
builds the images. A digest that the registry does not have still fails.

`--registry-address registry.example.com=registry.example.com:8443` looks up the images of
`registry.example.com` at another address, for example when a tunnel publishes the registry on another
port. The pins and the output keep the pinned name. The certificate has to fit the address, so it is a
name that resolves to the tunnel. `localhost` and loopback addresses are refused, because Docker talks to
them without TLS. Run `docker login` for the address when the registry needs credentials.
In a product, set `BAUKIT_REGISTRY_ADDRESS=HOST=ADDRESS` for `scripts/check-release.sh`, `scripts/release.sh`
and `scripts/promote.sh`.

Products call it through `scripts/check-release.sh`, which fetches the pinned Baukit version and its
tools, and refuses a tag that moved. See [Release and promote](deploying.md#release-and-promote).

## `baukit policy check`

```sh
baukit policy check [--root DIR] [--baukit-root DIR]
baukit policy check --resources FILE
```

It renders the `baukit-app` chart from `--baukit-root` (default `$BAUKIT_ROOT`) once with the
product's `deploy/values.yaml`. Then it runs `kustomize build` on every overlay under
`deploy/gitops/` and checks each namespace of the overlay as one bundle: the plain objects the
overlay applies, together with the chart render of every `baukit-app` HelmRelease that installs into
that namespace. A product that deploys only plain manifests needs no `deploy/values.yaml`. `base`
and kustomize Components are not overlays. Each bundle goes through one `kyverno apply` with two
policy sets the CLI embeds:

- the cluster policies from `deploy/platform/kyverno-policies/policies/`, except the ones that read
  cluster state no render has (the registry allowlist ConfigMap and image signatures). Admission
  still runs those, and the first output line names them.
- the bundle checks from `deploy/platform/lint/ci-policies/bundle/`: a PodDisruptionBudget for
  every Deployment or StatefulSet with more than one replica or an HPA with `maxReplicas` above 1,
  a NetworkPolicy with an ingress or egress rule for every workload, Service and HPA selectors that
  hit a workload in the render, and a backup for stored data. See
  [Backups of stored data](#backups-of-stored-data).

The bundle lands in a namespace labelled like a production tenant (`components/tenant` plus
`baukit.dev/environment: production`). Image tags in a chart render get a placeholder digest as a
release would pin one. Images in plain manifests stay as they are, so a tag without a digest fails
as it would at admission. Custom kinds get a schemaless CRD so kyverno parses them, whether the
platform knows the kind or not.
`helm`, `kustomize` and `kyverno` come from `PATH`; install the pinned versions with
`scripts/install-deploy-tools.sh --only helm,kustomize,kyverno`. Products run it as the `policy`
rule of `baukit check`: generated CI installs the tools before its `baukit check` step, and the
strict gate's `baukit-check` step installs them when `deploy/values.yaml` or `deploy/gitops/`
exists.

It prints `FAIL`, `AUDIT` or `ERROR` lines as `profile: policy: Kind/namespace/name: message`,
then one summary line per bundle. The profile is the overlay's name, or `<overlay>-<namespace>` when
the overlay has more than one namespace. A product without `deploy/values.yaml` and without an
overlay is skipped.

### Which namespaces are tenants

Most cluster policies select tenant namespaces by the label `baukit.dev/tenant: "true"`, so the check
has to know which namespaces carry it:

- When the overlay renders the Namespace object, its labels decide. Without the tenant label, the
  tenant policies and the bundle checks skip the namespace, and a note says so. The backup check still
  runs, because data needs a backup in every namespace.
- Otherwise the namespace counts as a tenant, the stricter reading. A note says so when no
  `baukit-app` release installs into it.
- `baukit-check.toml` can name a namespace that is no tenant:

  ```toml
  [policy]
  non-tenant-namespaces = ["devices"]
  ```

  The policies without a tenant selector still run on it, and a note names it on every run.

### Backups of stored data

The bundle check `bundle-backup` fails for an object that stores data and shows no backup:

| Object | What counts as a backup |
| --- | --- |
| CNPG `Cluster` | An enabled plugin with `isWALArchiver: true`, and a `ScheduledBackup` with `method: plugin` that names the cluster and that plugin and is not suspended |
| `PersistentVolumeClaim`, `StatefulSet` with `volumeClaimTemplates` | The annotation `baukit.dev/backup: cronjob/<name>`, where the render holds that CronJob and it is not suspended |
| `Bucket`, `BucketClaim` or `ObjectBucketClaim` of any API group except Flux | The same annotation |

The check reads manifests. It cannot tell whether the CronJob copies the volume, or whether a restore
works. A volume that CNPG creates for a Cluster is in no render, so it needs no annotation. A bucket that
no manifest declares, such as one named only in an environment variable, stays unchecked.

Data that you can afford to lose opts out with a reason:

```yaml
metadata:
  annotations:
    baukit.dev/backup: none
    baukit.dev/backup-reason: Test data. A seed Job recreates it.
```

`baukit.dev/backup: none` without a reason fails. To opt out a whole overlay, such as a testing
environment, put both annotations into its `kustomization.yaml`:

```yaml
commonAnnotations:
  baukit.dev/backup: none
  baukit.dev/backup-reason: Test data. A seed Job recreates it.
```

kustomize also copies `commonAnnotations` into pod templates, so adding them restarts the pods once. Use
a patch with a `target` to annotate only some objects. On the platform, the annotation on a Cluster also
silences `BaukitCnpgBackupMissing` and `BaukitCnpgBackupStale`.

### What gets a note

The check prints a note for everything it does not see:

- a HelmRelease of another chart. The HelmRelease object itself is checked, the objects of its chart
  are not.
- `valuesFrom` or `postRenderers` on a `baukit-app` HelmRelease, because the render leaves them out.
- a Flux Kustomization, which applies another path.
- a Secret that SOPS encrypted. The check needs no key: it reads the name, type and keys, and never
  prints or stores the values of any Secret.
- objects without a namespace. They go into the overlay's only namespace, or into `product` when
  there are several.
- a kustomization below a directory of `deploy/gitops/` that is no overlay itself.

### Which values render baukit-app

- With a `deploy/Chart.yaml`, the check reads its dependencies and finds `baukit-app` by name. Its
  values are the subtree under the dependency's `alias`, or under `baukit-app` without one, so
  `alias: application` renders `application:`. Keys of other dependencies never reach baukit-app.
  A missing subtree is a setup error. An umbrella chart without a baukit-app dependency renders no
  values profile and gets a note.
- Without a `deploy/Chart.yaml`, `deploy/values.yaml` is baukit-app's values, except top-level keys
  that belong to a sibling chart. A key is a sibling when `deploy/<key>-chart/` exists (`executor:`
  for `deploy/executor-chart/`), or when `baukit-check.toml` lists it:

  ```toml
  [policy]
  sibling-values = ["suite"]
  ```

  Every other key goes to helm, and the chart schema rejects an unknown one, so a typo such as
  `apii:` still fails with exit code 2. A note names the keys the check left out.
- The values of a HelmRelease in an overlay lose the same sibling keys. The release counts as
  `baukit-app` when the last segment of its chart path, or of the URL its `chartRef` points to, is
  `baukit-app`.

### Live objects

`--resources FILE` checks objects you dumped from a cluster instead of rendering the chart, so a
platform bump can preflight running tenants. `kyverno apply --cluster` does not evaluate
ValidatingPolicy rules, which is why the dump goes through the offline path. The file is a YAML
stream, or a `kubectl get -o yaml` List whose items the check unwraps:

```sh
kubectl get deploy,sts,job,cronjob,svc,netpol,pdb,hpa -n shop -o yaml > shop.yaml
baukit policy check --resources shop.yaml
```

Each namespace in the file becomes one profile named after it, labelled like a production tenant.
Objects without a namespace are left out with a note. Images are checked as they are, without the
placeholder digest, and `--root` and `--baukit-root` are not read. The backup check does not run on a
dump, because a dump need not hold the ScheduledBackups and CronJobs.

| Exit code | Meaning |
| --- | --- |
| 0 | No `FAIL` or `ERROR` line. `AUDIT` lines, from policies the cluster only reports, do not fail. |
| 1 | A policy that denies at admission, or a bundle check, failed or errored. |
| 2 | Setup error: no baukit checkout, a render that helm or kustomize rejects, or kyverno without a report. |

## `baukit models check`

Runs TLC over every model under `--models` (default `models`), or only the named ones, by the naming
rules in `models/README.md`. It passes without Java or a download while the directory holds no model.

`models check`, `models trace` and `models verify` need Java 11 or later. They use the TLC jar in `TLA2TOOLS_JAR`, or install
the one `deploy/tools.toml` pins, verified by sha256, into `.tools/bin` next to `models` (or
`$BAUKIT_TOOLS_DIR/bin`). The check scripts, `BaukitTrace.tla` and the specs of Baukit's own models are
built into the CLI, so a product needs no copies. A `models` directory with its own `check.sh` or
`trace-check.sh` runs that file instead.

## `baukit models trace`

Without `--collect` it checks the golden traces in `models/<Name>/traces` against the spec in `models/<Name>`. When
that folder holds no spec and `<Name>` is a Baukit protocol, such as JobLease, it takes the spec in the CLI. A trace
folder without either spec fails the command. `--collect` and `baukit models verify` follow the same rule.


`baukit models trace --collect DIR` merges the TLA+ trace files that every process wrote under `DIR`,
splits them per model and entity into `--out` (default `DIR.split`, emptied first), and runs
`trace-check.sh` from `--models` (default `models`) on the parts. It exits 0 when every part gets its
expected verdict, 1 when any is rejected, and prints every rejected file with its first unmatched line and
that line's event, and 2 when `DIR` is missing or a line lacks a merge field. The
[models README](../../models/README.md#collecting-traces-from-several-processes) gives the merge order
and the tie rule, and [jobs](jobs.md#check-a-multi-process-run-against-the-model) shows a compose run.

When a step of the model fits the rejected line except for a logged value, the verdict names the key and both values:

```text
FAIL  SyncPull/traces/pull.ndjson: expected accepted, got rejected at line 2: hi is 7 in the trace, the model expects 1
```

The text comes from the operators `Logged`, `LoggedIn` and `HasKeys` in `BaukitTrace.tla`. It lists up to five
differences when the model could take several steps. A verdict without it means that no action of that event could
start, or that the trace spec compares the value without these operators.

## `baukit models verify`

```sh
baukit models verify [--root DIR] [--mutants]
```

Checks that the code of a product follows its models. `models/verify.toml` names the paired test of each
model that has a trace spec:

```toml
[[paired]]
model = "Payment"
command = ["cargo", "test", "--manifest-path", "backend/Cargo.toml", "--test", "payment_trace", "--", "--include-ignored"]
mutant = { file = "backend/crates/app/src/payment.rs", old = "AND attempt = $2", new = "" }
```

When the test is a module of `backend/tests/main.rs`, the command ends in
`"--test", "integration", "payment_trace", "--", "--include-ignored"`.

The command runs three kinds of check:

1. `baukit check model-traces`: every event a trace spec names has an emission point in the code.
2. Each `command` runs in the repository root with `BAUKIT_TRACE_DIR` set to an empty directory. The test
   must pass and write at least one line for its model, and TLC must accept every trace it wrote.
3. The golden traces get the verdict in their file names.

The step `model-traces` of the strict gate sets `BAUKIT_TEST_POSTGRES_SERVER_URL`, so the fixtures of `baukit-test` share
one PostgreSQL server. If the test support of your product accepts a shared server only under nextest, use
`cargo nextest run` in `command`. With `cargo test` the paired test then fails in the gate.

The output ends with one line for each of them, `event names`, `paired traces` and `golden traces`, with `ok`
or `failed`.

| Key | Meaning |
| --- | --- |
| `model` | The directory under `models/`. |
| `command` | Program and arguments of the test. |
| `env` | More environment variables for the test. |
| `runs` | `"file"`, the default: every trace file is one run. `"directory"`: the files of one directory come from several processes of one run, and the command merges them as `models trace --collect` does. |
| `mutant` | A bug to plant in `file`: `old` occurs once and becomes `new`. Only `--mutants` reads it. |

`--mutants` copies the repository into `.tools/model-mutants`, and first runs each paired test once without a
mutant. The test must pass and TLC must accept its traces. Otherwise one error names the test and the reason,
and its mutants are not judged. Then the command plants each `mutant`, runs its paired test and expects TLC to reject a trace. A
mutant whose traces all pass is reported as `SURVIVED`. A mutant that does not compile or leaves no trace is an
error, not a catch.

An `invalid` trace is an error too. A state key or an event name that the trace spec does not know, or a
missing key, says that the mutant damaged the recording and nothing about the model. This also holds when TLC
rejects another trace of the same run, because a damaged line can be missing there. Plant a bug that leaves
the logged lines complete.

A repository without a trace spec and without `models/verify.toml` passes without Java, a test or a
download. The command exits 1 on a finding and 2 when it cannot run, for example when `old` no longer
occurs in the file. The strict gate runs it as the step `model-traces`, and the nightly workflow runs
`--mutants`.

## `baukit models coverage`

```sh
baukit models coverage DIR [--root DIR]
```

Reads the trace files a test run wrote under `DIR`, its `BAUKIT_TRACE_DIR`, and compares them with the models
under `models/`. It reports three gaps:

- a model without a `<Name>Trace.tla`
- a model with one that no line under `DIR` names
- an event the trace spec maps with `IsEvent` that no line has, such as `SyncPull: Erase`

Golden traces in `models/<Name>/traces` do not count, because no code wrote them in this run. `baukit models
verify` prints missing events as a note and does not fail on them.

`[models]` in `baukit-check.toml` holds the settings, in the same form as `[protocols]`. The rule is
`trace-coverage`. A waiver names a `model`, and an `event` when only that event has no trace yet:

```toml
[[models.waivers]]
rule = "trace-coverage"
model = "Payment"
event = "Refund"
reason = "The refund endpoint is not built yet."
```

A waiver without a reason fails, and so does one whose gap is closed.

## `baukit models stale`

```sh
baukit models stale [--root DIR]
```

Reads the `Synced: <sha>` header line of every model under `models/` and every SMT check under
`deploy/platform/lint/policy-smt`, and prints the commits since that sha that touched a `Guards:` path
or a file that emits the model's trace events. A model with no such commit prints `in sync`. When the
clone lacks the sha, as a shallow CI checkout does, the line says so and names no commits. The command
is a report: it exits 0 whatever it lists and 1 only when git cannot run.
`python3 scripts/list-proofs.py --stale` prints the same report. The
[models README](../../models/README.md#proof-headers) says what to do with each listed commit.

## `baukit architecture`

```sh
baukit architecture [--root DIR] [--out docs/architecture.md] [--check]
```

Renders `docs/architecture.md` from files the product already has: `baukit.toml`,
`data-inventory.toml`, `deploy/values.yaml`, the NetworkPolicies under `deploy/gitops/`,
`backend/openapi.json` and `models/`. The baukit TLA+ models of the capabilities in use label the
edges they cover. The file holds a context view and a container view in Mermaid, and tables for
data flows, hosts, network policies, interfaces and protocols. Runtime traces stay out, so the same
inputs always give the same bytes.

An external call starts at the processes that `callers` names in its `[egress.*]` entry: `api`,
`worker`, `migration-job` or `outside-chart`. The last one is for a process that the product's chart does
not deploy, such as a backup job of the cluster. The container view draws it in its own zone, and the data
flow table names no protocol, identity or control for it, because baukit does not run it. Entries with the same recipient and caller share one edge, and the edge
carries only their data classes. An entry without `callers`, or with a process the product does not
run, gets no edge for it and a line under `## Gaps`. Any other value fails the render and
`baukit check data-inventory`.

An input that is missing shows up under `## Gaps` instead of failing the render. Name who runs the
product in `baukit.toml`; without it the context view shows `operator: TODO`:

```toml
[architecture.operator]
name = "Example GmbH"
location = "EU"
hosting = "Hetzner Falkenstein" # optional
```

`--check` writes nothing and exits 1 when the file is missing or stale, like
`baukit check architecture`. `make architecture` runs the command through `make/baukit.mk`, which
the template owns.

## `baukit platform architecture`

```sh
baukit platform architecture --write [--update] [--charts fetch|cached] [--png DIR]
baukit platform architecture --check [--charts fetch|cached] [--png DIR]
```

Run it in the checkout of a Flux GitOps repository. It renders every object that Flux would apply and writes three
files, and a fourth one [on request](#get-an-alert-for-an-unlisted-destination):

| File | Holds |
| --- | --- |
| `docs/platform-architecture.md` | Pictures of the calls between apps, of external services, of requests through objects and of each app with its neighbours, tables for shared services and network paths, and the gaps. |
| `docs/platform-architecture.json` | Every node and arrow with the object, file and variable that proves it. |
| `platform-map.lock` | The commit of every app that the map was drawn from. |

The files name your apps and vendors, so commit them only to a private repository. They hold no value of a
Secret.

The command needs `git`, `tar`, `flux`, `helm` and `kustomize` in `PATH`, and no cluster.

| Flag | Default | Effect |
| --- | --- | --- |
| `--write` | | Writes the files. Apps that the lock lacks are added to it, the others keep their commit. |
| `--update` | off | With `--write`, moves every app to the newest commit that its checkout has fetched. Run `git fetch` in the checkouts first. |
| `--check` | | Writes nothing. Renders the locked commits and exits 1 when a file is stale. |
| `--root DIR` | `.` | The checkout of the GitOps repository. |
| `--cluster PATH` | the only folder in `clusters/` | The folder of the cluster, such as `clusters/example`. |
| `--checkouts DIR` | the parent of the root | Holds a checkout of every app, each in a folder with the name of its repository. |
| `--chart-cache DIR` | `.helm-cache` | Where downloaded charts are, relative to the root. Keep it out of Git. |
| `--charts` | `fetch` with `--write`, `cached` with `--check` | Whether a missing chart may come from the network. |
| `--png DIR` | off | Also draws every picture as a PNG file. Installs the pinned merman-cli and font below `.tools` of the root or `BAUKIT_TOOLS_DIR`. A picture of 4096 pixels or more fails the export. |

`--check` names what changed:

```text
docs/platform-architecture.json is stale
new arrow: app/orders -> app/billing (http)
docs/platform-architecture.md is stale
run `baukit platform architecture --write` and commit the files
```

### Check the map in CI

`--check` reads the locked commit of every app, so CI needs a clone of each app with that commit in its history. A
shallow clone lacks it. Clone each app of `platform-map.lock` next to the GitOps repository:

```sh
git clone --no-checkout --single-branch --branch main https://git.example/acme/orders.git ../orders
```

CI also needs the charts. Cache `.helm-cache`, or pass `--charts fetch`.

### Correct the map

`platform-map.toml` in the root of the GitOps repository adds what no manifest says:

```toml
not_a_call = ["ORDERS__PUBLIC__URL"]

[[member]]
namespace = "orders-jobs"
node = "app/orders"

[groups]
"platform/search" = "data"

[kinds."widgets.example/Widget"]
readers = ["widgets/widget-operator"]
role = "request"
```

- `not_a_call` lists variables whose address the app never calls.
- `[[member]]` gives a namespace, or with `workload` one workload in it, another node.
- `[groups]` sets the group of a node in the JSON file.
- `[kinds]` names the accounts, as `<namespace>/<account>`, that act on a kind baukit doesn't know. `role` is
  `request`, `delivery` or `platform`, and the picture shows only requests. Without an entry the command fails and
  names the kind and its file.

### Get an alert for an unlisted destination

Name a file in `platform-map.toml`, in a folder that Flux applies:

```toml
destinations_rule = "platform/declared-destinations.yaml"
```

`--write` then also writes a `PrometheusRule` there with the `[egress.<name>]` entries of every app, and `--check`
fails when the file is missing or older than the locked inventories. Add the file to the `kustomization.yaml` of its
folder, if there is one. The alert `BaukitEgressDestinationUndeclared` of the chart `baukit-platform-observability`
fires when an app calls a destination without an entry. Until Flux has applied the file, the alert never fires. All
of this works without a kubeconfig.

### What the map can't show

Without an `observed.json` in the root of the GitOps repository nobody has seen a call, so every arrow is dotted or
dashed. `observed.json` has the format of the JSON file above with `"source": "observed"`. A call that its
metrics or traces show gets a solid arrow. [`baukit platform observe`](#baukit-platform-observe) writes the file. When
only the calling pod names the callee, the arrow has the text "reported by the caller" and stays dotted, or dashed
grey if no file declares the call. A network flow that no file explains gets a dashed grey one.

`## Gaps` in the page starts with what no render can know, such as an address that exists only in a Secret or a CI
job that writes to Git. After it comes each gap of this platform with its file, such as a chart that isn't cached.
An app that holds a public address only to name it gets one line with the variables and no arrow. An object of the
GitOps repository that belongs to the whole cluster, such as a `ClusterIssuer`, has no owner. It gets neither an arrow
nor a line.

## `baukit platform observe`

```sh
baukit platform observe --kubeconfig FILE [--root DIR]
```

Asks the Prometheus of a cluster, through the Kubernetes API with `kubectl`, which calls were seen. It writes
`observed.json` into the root of the GitOps repository and prints the comparison with
`docs/platform-architecture.json`:

```text
declared and seen: 14
declared, never seen: app/orders -> external/example-mail (mail)
seen, not declared: app/billing -> external/unknown:rates (rates)
wrote observed.json
```

| Flag | Default | Effect |
| --- | --- | --- |
| `--kubeconfig FILE` | required | The cluster. The command never uses the current context. A cluster without any app namespace of the map is an error. |
| `--root DIR` | `.` | The checkout of the GitOps repository. |

Run `baukit platform architecture --write` before it, for the declared calls, and again after it, to draw what was
seen. `observed.json` holds no counts, times, pod names or IP addresses, so it changes only when a call appears or
is 90 days old.

The kubeconfig needs `get` on `services/proxy` in the namespace `observability`. The cluster needs the recording rules
of the charts `baukit-observability` and `baukit-platform-observability`, which remember each call for 90 days. Until
they have run for 90 days, "never seen" means "not since the rules were installed".

| Source | Shows | Who says it |
| --- | --- | --- |
| `egress_requests_total` | Calls through `baukit-egress`, by destination | The calling pod. The namespace and container come from the Kubernetes API. |
| `webhook_requests_total` with `outcome="success"` | Webhooks that an app accepted, by sender | The receiving pod, after it checked the signature. Refused calls don't count, because anyone can send one. |
| Service graph, a span from both ends | Calls between workloads | The Kubernetes API names both ends. |
| Service graph, a span from the caller | Calls to a host | The Kubernetes API names the caller, and the caller names the host. |

The last row has the evidence `caller-report` in `observed.json`, because a pod can invent a host. It counts for one
day, not for 90. When one workload reports more than 20 hosts that no file lists, the file has a gap with the name of
the workload and none of the hosts.

Nothing looks for other connections. A database call, or a process without `baukit-egress` and without traces, isn't
in the comparison.

## The control catalog

`compliance/controls.toml` lists baukit controls `BK-nn`. A product file adds its own controls with another prefix; see [Compliance](compliance.md). Each has a title, a statement, the
framework clauses it maps to and the gate steps, tests and files that enforce it:

```toml
[frameworks.asvs]
title = "OWASP ASVS 5.0.0"
source = "https://github.com/OWASP/ASVS/tree/v5.0.0/5.0/en"

[[control]]
id = "BK-08"
title = "Rate limiting on every route"
statement = "Every HTTP route sits inside the rate limiter."
enforced_by = [{ step = "baukit-check" }, { test = "rust/crates/baukit-ratelimit/tests/shared_route_group.rs", name = "rest_and_external_callers_consume_the_same_route_group_bucket" }]
mappings = { asvs = ["V2.4.1"] }
```

Cite a clause only after checking it against the framework's `source`. Leave a framework out
rather than guess.

`baukit compliance oscal` writes an OSCAL 1.1.3 component definition next to the catalog, which
BSI IT-Grundschutz++ tooling reads. It holds one control implementation for the baukit controls
and one per framework, with an implemented requirement per clause. Control ids for clauses are
the framework key, an underscore and the clause in lowercase with other characters folded to
dashes (`asvs_v2.4.1`). UUIDs derive from names, so the file changes only when the catalog does.
`--check` fails on a stale file instead of writing it. In baukit, `cli/tests/oscal_schema.rs`
downloads the NIST OSCAL v1.1.3 component schema, checks its SHA-256 and validates the
committed file against it.

## Reference

- [`cli/README.md`](../../cli/README.md)
- [`lint/README.md`](../../lint/README.md)
- [`baukit.toml` reference](manifest.md)
- [Scaffold a product](scaffolding.md)
- [ADR 0010: scaffolding lifecycle](../adr/0010-scaffolding-lifecycle.md)
- [ADR 0013: code rules enforced by baukit check](../adr/0013-code-rules-enforced-by-baukit-check.md)
- [ADR 0045: the map of a platform](../adr/0045-platform-map-from-manifests.md)
- `cli/src/main.rs`, `cli/src/check/mod.rs`, `cli/src/doctor.rs`
