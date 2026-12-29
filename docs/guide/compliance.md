# Generate compliance documents and keep the data inventory current

A product answers the same questions in every customer security review and every app store
listing: which measures protect the data, which columns hold personal data, who receives it and
how a user gets it deleted. Baukit keeps the answers in two files and generates the documents
from them, so they change in the same commit as the code.

## The two source files

`compliance/controls.toml` holds controls. Baukit ships its own catalog (`BK-nn`, see
[the control catalog](cli.md#the-control-catalog)). A product adds controls in its own
`compliance/controls.toml` with no `[catalog]` table. Product ids use their own prefix, such as
`APP-01`. A product file may declare frameworks the baukit catalog lacks, but it cannot redefine
one baukit already has.

```toml
[[control]]
id = "APP-01"
title = "Product backups"
statement = "The operator restores the product database from a nightly backup."
enforced_by = [{ file = "deploy/backup.yaml" }]
mappings = { gdpr = ["Art. 32(1)(c)"], iso27001 = ["8.13"] }
```

`data-inventory.toml` at the product root classifies every column of every table the migrations
create. `baukit new` writes a complete one for the chosen flavor. Each table names a purpose, a
retention, a GDPR legal basis, and for tables with personal data how it is erased and exported:

```toml
[tables.items]
purpose = "service"
retention = "until the user deletes the item or the account"
legal_basis = "Art. 6(1)(b) GDPR"
erasure = { delete = "DELETE FROM items WHERE owner_id = $1" }
export = { route = "GET /items" }

[tables.items.columns]
id = { category = "identifier", personal = false }
owner_id = { category = "user-id", personal = true }
name = { category = "user-content", personal = true }
created_at = { category = "operational", personal = false }
```

An existing product without the file runs `baukit compliance inventory init`. It writes
`data-inventory.toml` with every migrated table and column commented out and unclassified, so
`baukit check data-inventory` fails on each column until someone fills it in. It refuses to
overwrite an existing file.

A column can override the table's `purpose`, `retention` and `legal_basis`. Categories are
`identifier`, `operational`, `user-id`, `name`, `email`, `phone`, `user-content`,
`pseudonymous`, `credential`, `device-id`, `purchase`, `location` and `health`. Every category
except `identifier` and `operational` must be marked personal.

Erasure and export coverage lives here. `erasure = { delete = "..." }` names text that must
appear in the backend's non-test Rust source, usually the `DELETE` statement or the function that
erases the rows. `export = { route = "GET /me" }` names an OpenAPI operation that returns the
rows. When neither applies, `{ exempt = "reason" }` states why, and the reason shows up in the
record of processing for a reviewer to judge.

`[egress.<name>]` lists every outbound destination with its recipient, role (`subprocessor`,
`own-infrastructure` or `third-party`), purpose, location and the data categories it receives.
`callers` names the processes that open the connection, any of `api`, `worker` and `migration-job`, or
`outside-chart` for a process that your chart does not deploy:

```toml
[egress.bookkeeping]
recipient = "Ledger Cloud"
role = "subprocessor"
purpose = "book the day's orders"
location = "EU"
data = ["purchase"]
callers = ["worker"]
```

A call of the product to itself, such as the readiness probe of a compose healthcheck, names the product
as `recipient`. The architecture document and the record of processing leave it out.

When two processes send different data to one recipient, write one entry per destination, each with
its own `data` and `callers`.

These fields of an `[egress.<name>]` entry are optional:

| Field | Meaning |
|---|---|
| `recipient_id` | The id of the recipient in baukit's catalog, `cli/src/compliance/inventory/recipients.toml`. The catalog knows the recipient's hosts and npm packages. Leave the field out for a recipient the catalog lacks. |
| `config` | The key that holds the address: a backend config key such as `flags.ofrep_url`, or the name of a policy slot of the app, such as `SOCKET_URL`, without `EXPO_PUBLIC_`. |
| `side` | `server`, the default, for a connection that the backend opens. `client` for one that the web or mobile app opens. A client entry has no `callers`. |
| `apps` | The peer products behind the destination, by the `[app] name` in their `baukit.toml`. Only for the role `own-infrastructure`. |
| `hosts` | The host names of a recipient the catalog lacks. `*.` covers every subdomain. |

The catalog lists companies and public services, among them identity, billing, health, chat and analytics vendors.
To add one, append a `[[recipient]]` with `id`, `name`, `group` and the public `hosts` to `recipients.toml`,
plus `packages` when an npm package of the vendor sends data from the app. Your own products and private hosts
stay out of it.

A vendor that both the backend and the app reach needs two entries, one per side:

```toml
[egress.fonts]
recipient = "Example Fonts"
role = "third-party"
purpose = "load the fonts of the web app"
location = "EU"
side = "client"
hosts = ["cdn.fonts.example"]
```

`[ingress.<name>]` declares a webhook, a route that an outside party calls to deliver data. `route` is the
method and path as the product serves it. `recipient_id` is optional and works as above. Count the
route with `baukit_http::count_webhooks("<name>")`, so its `webhook_requests_total` carries the same name:

```toml
[ingress.revenuecat]
sender = "RevenueCat"
recipient_id = "revenuecat"
route = "POST /v1/billing/webhooks/revenuecat"
purpose = "learn about renewals and refunds"
location = "US"
data = ["purchase"]
```

`[reports.<name>]` declares data an app sends that ends in no table, such as error reports in the
server logs. [Declare error reports](#declare-error-reports) explains its values.

`[store]` holds the app store answers the tables cannot give: the account deletion URL, whether
the app tracks users, and the iOS required-reason APIs it calls.

## Declare error reports

A web or mobile app that uses the baukit telemetry client sends
[error reports](observability.md#client-error-reports). No migration creates a column for them, so
the inventory names them on their own. The templates bring this entry:

```toml
[purposes.diagnostics]
description = "Find and fix errors in the app."
store = "diagnostics"

[reports.client-errors]
purpose = "diagnostics"
description = "The app reports the type of an error to the product's own server."
data = ["crash", "diagnostics"]
linked = true
optional = false
retention = "14 days in the server logs"
legal_basis = "Art. 6(1)(f) GDPR"
```

All seven keys are required.

| Key | Values |
|---|---|
| `purpose` | A key of `[purposes]`. The store purpose `diagnostics` is for finding and fixing errors. |
| `description` | What the report holds and where it goes. |
| `data` | `crash` for unhandled errors, `diagnostics` for handled errors and other technical data, or both. The client sends both. |
| `linked` | `true` when a report can be tied to the person who sent it, else `false`. |
| `optional` | `true` only when every user can use the app without sending the report. |
| `retention` | How long the report stays, in your log store. The platform keeps logs for 14 days. |
| `legal_basis` | GDPR Art. 6(1)(x) or Art. 9(2)(x). |

Several reports with the same `data` give one store answer. It says linked when one of them is
linked, and required when one of them is not optional. Both stores also ask about sharing and
tracking. The Play answers say that reports are not shared. Correct that by hand if you send them
to a third party. Tracking follows `[store].tracking`, as for columns.

| In the inventory | Apple privacy manifest | Google Play Data safety |
|---|---|---|
| `crash` | `NSPrivacyCollectedDataTypeCrashData` | App info and performance: Crash logs |
| `diagnostics` in `data` | `NSPrivacyCollectedDataTypeOtherDiagnosticData` | App info and performance: Diagnostics |
| `store = "diagnostics"` | App functionality, whose text includes "minimize app crashes" | Analytics, whose text includes "to diagnose and fix bugs or crashes" |

The mapping follows these texts, read on 2026-12-23:

- Apple, [App privacy details](https://developer.apple.com/app-store/app-privacy-details/)
- Apple, [NSPrivacyCollectedDataType](https://developer.apple.com/documentation/bundleresources/app-privacy-configuration/nsprivacycollecteddatatypes/nsprivacycollecteddatatype)
  and [NSPrivacyCollectedDataTypePurposes](https://developer.apple.com/documentation/bundleresources/app-privacy-configuration/nsprivacycollecteddatatypes/nsprivacycollecteddatatypepurposes)
- Google, [Provide information for Google Play's Data safety section](https://support.google.com/googleplay/android-developer/answer/10787469?hl=en)

### Whether a report is linked to a person

Apple asks whether data is linked to the user's identity. Google's form has no such question. The
templates answer `linked = true`, because the access log keeps the client address and time for as
long as the report. Write `false` only when no log or table you keep can lead from a report to the
person who sent it.

Apple counts data as linked when it is tied to the identity through an account, a device or other
details. To call it not linked, you have to remove direct identifiers before you collect the data,
and never link it back or tie it to data that allows it. What privacy law calls personal data counts
as linked. These facts are true for the generated product. Check them against your own code.

Facts that speak for `false`:

- A report holds the error type, component, route template, app version, app build, request id,
  trace id and time. It has no subject, no install or device id and no user agent.
- The relay asks for no sign-in, drops every other attribute and writes no owner and no IP address
  into the log line.

Facts that speak for `true`:

- The request id and the trace id also stand in other log lines and spans of the failed request. If one
  of them names a person, the report leads to that person. The generated request log has no subject.
  Look for lines of your own that have one.
- In a product with sign-in, some log lines about a session rotation name the session family.
  `baukit_auth_browser_sessions` stores it next to the subject.
- The access log of the platform's Traefik records the client address and time of each report, and
  so does the nginx of the web image for the requests that pass it. Together with the time, an entry
  can lead to a report. The platform keeps both logs for the same 14 days.
- In a support session the client also sends messages, stacks and the last routes. The relay drops
  them unless you set `accept_debug`. With it, a report can hold a name or whatever else an error
  message contains.

## What `baukit check data-inventory` enforces

The rule reads `backend/migrations` (or `doctor.migrations` from `baukit.toml`) in file order and
fails when:

- a column a migration creates is not classified, or a classified column no migration creates;
- a migration uses a statement the reader does not follow;
- a synced table has a primary key, unique constraint or unique index without its owner column. A table
  is synced if it has `revision`, `deleted_at` and an owner column. The owner column is `owner_id`, or
  `user_id` in a table without `owner_id`. A client picks the ID, so a second account learns from the
  conflict that the first one has it. [`data-inventory.global-keys`](check-settings.md#data-inventory)
  accepts a table with a reason;
- a personal table lacks erasure or export, or names a delete text or route the product lacks;
- a column has an unknown `class`, or a `confidential-prototype` column has no `read_audit`;
- the backend or a baukit crate it depends on opens an egress destination `[egress]` does not
  list, or `[egress]` lists one nothing opens;
- `web/package.json` or `mobile/package.json` lists the npm package of a catalog recipient under
  `dependencies`, and no client entry has that `recipient_id`;
- `web/csp/origins.ts` or `mobile/src/csp/origins.ts` allows a host that no client entry covers, through
  its `recipient_id` or its `hosts`, or names a policy slot that is no client entry's `config`. The slots of
  the template (`API_URL`, `OIDC_ISSUER`, `LOCAL_OIDC_ISSUER`, `MEDIA_ORIGIN`, `POSTHOG_HOST` and
  `SUITE_HUB_API_URL`) need no entry. A host that is put together at run time, such as
  `https://${region}.vendor.example`, fails;
- an `[ingress]` route is neither in the OpenAPI schema nor a string in the backend source;
- the OpenAPI schema has a `POST` route under `webhooks` or `inbound` that ends in the id of a catalog
  recipient, and no `[ingress]` entry names it. The check does not see other undeclared webhooks;
- the backend makes a `GuardedClient`, `GuardedConnector` or `GuardedGrpcChannel` with a name that is not
  a string literal, such as a parameter or a constant. The finding has the file and line. Let the helper
  return the `EgressOptions`, and write `GuardedClient::new("ledger", options)` at each place that needs a
  client. Code under `#[cfg(test)]` may use any name;
- a `[reports.<name>]` entry lacks a value, names a purpose `[purposes]` does not define, or has no
  GDPR legal basis;
- an app uses the baukit telemetry client and `[reports]` is empty. The rule looks for a TypeScript
  or JavaScript file that imports `@baukit/telemetry-web` or `@baukit/telemetry-native` and names
  `createTelemetryClient` or `otlpLogsRequest`. It skips comments and tests. A dependency on the package
  alone is no finding, because the package also holds the error screen;
- `mobile/privacy-manifest.json` differs from what the inventory produces, or
  `mobile/app.config.ts` does not pass it to Expo;
- `[store].accessed_apis` names a category or reason code Apple does not define;
- a mobile app with an `account-management` purpose has no `https://` `account_deletion_url`, or one on a
  reserved name such as `example.com`, `localhost` or an IP address. The generated values are notes
  until `[release] live = true`;
- `baukit.toml` sets `[release] live = true` and `account_deletion_url.production` is empty or equals
  `account_deletion_url.testing`. Before that it is a note.

[Store readiness](store-readiness.md) covers the rest of an app store submission.

The migration reader understands `CREATE TABLE`, `ALTER TABLE` with `ADD COLUMN`, `DROP COLUMN`,
`RENAME COLUMN` and `RENAME TO`, and `DROP TABLE`. It reads primary keys, unique constraints and
unique indexes. It ignores other indexes and constraints, comments, functions, triggers, roles,
grants, row level security and policies, views (materialized ones too, since their columns come from
classified tables), temporary tables and data statements, including `WITH` queries. Anything else,
such as `CREATE FOREIGN TABLE` or a `DO` block that adds a column, fails with the file and the
statement's first words. Rewrite the migration in a form the reader follows rather than working
around the error.

Baukit crates open some destinations on the product's behalf: `oidc` and `idp` (baukit-auth),
`keycloak-admin` (baukit-erasure, used for every identity provider), `mcp-introspection`
(baukit-mcp), `flagd` (baukit-flags), `audit-archive` (baukit-archive-s3), `expo` (baukit-push)
and `suite-peer` (baukit-suite with `delivery`). The check adds them when the backend depends on the crate with the needed feature.

## Prototype data and TISAX

Class a column that holds a customer's prototype data:

```toml
[tables.prototypes]
read_audit = "drawing: Confidential<String>"

[tables.prototypes.columns]
drawing = { category = "operational", personal = false, class = "confidential-prototype" }
```

`read_audit` names the backend code that loads the column as `baukit_audit::Confidential<T>`. That
type returns the value only after it has written an audit entry with the actor, record id and
purpose. The check finds the text in the code, but it cannot see a second query that loads the same
column as a plain `String`. Look for that in review.

The VDA ISA workbook refers chapters 1 to 7 to ISO 27001 controls, and `control-matrix.md` lists
them. Chapter 8 (prototypes) covers buildings, transport, test drives and events, and chapter 9
covers data protection. Neither has an ISO 27001 reference, so the operator answers them.

## Render the documents

```bash
baukit compliance render            # writes compliance/generated/
baukit compliance render --out docs/compliance
```

The render merges the product controls into the baukit catalog and writes:

| File | Content |
|---|---|
| `tom.md` | The Article 32 TOM document (Technische und organisatorische Maßnahmen) with German headings per Art. 32(1)(a) to (d) and Art. 25. |
| `control-matrix.md` | Every SOC 2 Trust Services Criterion and every ISO/IEC 27001:2022 Annex A control with the controls that map to it, and the VDA ISA (TISAX) chapters by their ISO 27001 controls. |
| `asvs-l2-checklist.md` | Every ASVS 5.0 level 1 and level 2 requirement, checked when a control maps to it. |
| `component-definition.json` | The merged catalog as an OSCAL 1.1.3 component definition. |
| `record-of-processing.md` | The GDPR Art. 30(1) record: purposes, personal columns, reports, recipients, transfers, erasure and export. |
| `subprocessors.md` | Recipients with the `subprocessor` role. |
| `play-data-safety.md` | Answers for the Play Console Data safety form. |
| `PrivacyInfo.xcprivacy` | The iOS privacy manifest. |
| `c5-architecture.md` | The C5 criteria COS-03, COS-04, COS-06 and OIS-03, each pointed at what `docs/architecture.md` shows for it. Written only when the product has that file. |

With a mobile app it also writes `mobile/privacy-manifest.json`, which `mobile/app.config.ts`
passes to Expo as `ios.privacyManifests`, so the native build carries the same answers.

A clause no control maps to shows as `open` (`Offen` in the TOM document). The render never
invents a mapping. Those rows are the work left for the product or its operator. Mappings to an
ISO 27001, SOC 2 or ASVS clause the CLI does not list fail the render.

The clause lists live in `compliance/frameworks/` in baukit. They hold identifiers and short
self-written names only. Read each clause's text at the `source` URL in that file.

## Describe the architecture

Auditors ask for a picture of the system: who uses it, which zones it runs in, every connection with
its protocol and identity, and every third party that receives data. `baukit architecture` renders
that picture into `docs/architecture.md` from files the product already keeps:

```bash
baukit architecture            # or: make architecture
baukit check architecture      # fails when the file is missing or stale
```

It reads `baukit.toml`, `data-inventory.toml`, `deploy/values.yaml`, the NetworkPolicies under
`deploy/gitops`, `backend/openapi.json` and `models/`. The file holds a context view and a container
view in Mermaid, a data flow table with the control on each edge, the hosts, the network policies,
the interfaces per OpenAPI tag and auth scheme, and the protocol models. A missing input shows as a
line under `## Gaps`. Each external call starts at the processes its `[egress.*]` entry names in
`callers` and carries only the data of the entries that name that process. An entry without
`callers` is a gap and gets no edge. Name the operator in `baukit.toml` to close the first gap:

```toml
[architecture.operator]
name = "Example GmbH"
location = "EU"
```

The subgraphs of the container view are the trust zones, and the starter threat model lists the
same zones in its `## Trust zones` table. `baukit compliance render` points the C5 criteria
COS-03, COS-04, COS-06 and OIS-03 at the file, and `baukit evidence` puts it into the bundle.
Commit the file with the change to its inputs, so review sees both.
[ADR 0037](../adr/0037-generated-architecture-description.md) records the decision.

## Customer criteria and contracts

[`docs/compliance/c5-customer-criteria.md`](../compliance/c5-customer-criteria.md) answers the
BSI C5:2026 complementary customer criteria once for every product: which `BK-nn` control covers
each one and what the operator still has to do. Its last section summarizes post-quantum
readiness.

That readiness lives in the catalog. Each `[[crypto]]` entry in `compliance/controls.toml` names a
use of cryptography, its algorithm, the file that calls it, a `quantum` rating (`resistant`,
`hybrid` or `vulnerable`), a plan and optionally the controls that rely on it:

```toml
[[crypto]]
name = "Outbound webhook signatures"
algorithm = "HMAC-SHA256 with a per-subscription secret"
file = "rust/crates/baukit-core/src/webhook_signature.rs"
quantum = "resistant"
plan = "A symmetric MAC with a 256-bit key. No change needed."
```

`baukit check compliance` fails when the file does not exist, a control id is unknown, a name
repeats, or the rating is not one of the three. Only a full catalog (with `[catalog]`) holds
crypto entries.

[`docs/compliance/contracts/`](../compliance/contracts/README.md) holds templates for a data
processing agreement with the rendered TOM document as its annex, a DORA exit and audit-rights
annex and a HIPAA business associate agreement. Copy them into the product, fill the
`{{product.*}}` fields once, and fill `{{customer.*}}` per signed copy. They are templates, not
legal advice.

## Collect the evidence of a release

An auditor for SOC 2 Type II or ISO 27001 asks for the same files every release. `baukit evidence`
puts them into one tar archive and signs it with the product cosign key:

```bash
baukit evidence --release v1.4.0
baukit evidence --release v1.4.0 --attestations build/attestations --allow-missing policy-report
```

| Directory in the archive | Taken from | Default flag value |
|---|---|---|
| `sbom/` | `*.cdx.json` and `*.spdx.json` release assets and `--attestations` directories | |
| `vex/` | `*.openvex.json` and `*.vex.json`, same sources | |
| `provenance/` | `*.slsa.json`, `*.provenance.json` and `*.intoto.jsonl`, same sources | |
| `gate/` | `timings.txt` of the last gate run | `--gate-dir`, else `.quality-gate` when it holds `timings.txt`, else `.ci-gate` |
| `policy-reports/` | every `*.json` file | `--policy-reports .ci-gate/policy-reports` |
| `restore-drills/` | each continuity record and its `.sigstore.json` signature | `--restore-drills .ci-gate/platform-e2e/continuity` |
| `controls/` | `control-matrix.md` and `component-definition.json`, rendered from the catalog at that moment, and `architecture.md`, the product's `docs/architecture.md` when it exists | |

Release assets come from the GitHub release named by `--release`, through `gh release download`
(`--repo owner/name` when `gh` cannot infer it). Everything else is read from the checkout, so the
command refuses to run unless HEAD is the commit the tag points to. Run it after that commit's gate and
platform e2e run.

The archive lands at `<out>/baukit-evidence-<release>.tar` (`--out`, default `evidence` in the gate directory) with
a `manifest.json` that lists every file with its kind, source and SHA-256. cosign signs it into
`baukit-evidence-<release>.tar.sigstore.json` with `--key` (default `env://COSIGN_PRIVATE_KEY`, password
in `COSIGN_PASSWORD`), then verifies that signature with `--public-key` (default `deploy/cosign.pub`, which the product
commits as `deploy/gitops/README.md` describes).
`--signing-config` defaults to `deploy/cosign-signing-config.json` when it exists, as for image signing.
An auditor checks the archive with:

```bash
cosign verify-blob --key deploy/cosign.pub --insecure-ignore-tlog=true \
  --bundle baukit-evidence-v1.4.0.tar.sigstore.json baukit-evidence-v1.4.0.tar
```

The command fails when a category has no file. `--allow-missing KIND` (one of `sbom`, `vex`,
`provenance`, `gate-summary`, `policy-report`, `restore-drill`, `control-matrix`) accepts the gap and
writes it under `missing` in the manifest, so the archive says what it lacks.

### Restore drill records

The platform e2e suites `backup-restore`, `postgres-failover` and `restore-test-cronjob` each write a
continuity record (`fixtures/continuity/result-v1.schema.json`). With `BAUKIT_EVIDENCE_COSIGN_KEY` set
to a cosign key reference, `deploy/platform/e2e/run.sh` signs each record into
`<record>.sigstore.json` after the suites pass (`BAUKIT_EVIDENCE_SIGNING_CONFIG` passes a signing
config). `baukit evidence` verifies every record against `--public-key` and refuses a record without a
signature or with one that does not match, so the archive holds only drills the product key signed.

The `postgres-restore-test` CronJob logs a `restore drill timing:` line with the restore start, the
moment it verified the sentinel and the moment it wrote the sentinel. The `restore-test-cronjob` suite
turns that line into its record. In a long-lived cluster, copy the line from the job log and run
`deploy/platform/e2e/continuity.py record` and `continuity.py sign` the same way.

### Release workflow

baukit's own `release.yml` does not run `baukit evidence`: it holds no cosign key secret, and its
release carries SBOMs only. Run the command by hand for a release that needs an archive, then attach
the two files with `gh release upload <tag> .ci-gate/evidence/baukit-evidence-<tag>.tar*`.

## Reference

- [BSI TR-03161 for health apps](tr-03161.md)
- [PCI DSS SAQ A](pci-saq-a.md)
- [CLI](cli.md)
- [Privacy](privacy.md)
- `cli/src/compliance/`, `cli/src/evidence/`, `cli/src/check/data_inventory.rs`
