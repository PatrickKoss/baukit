# Export account data and let customers switch

GDPR Art. 20 gives a person the right to take their data with them in a machine-readable format.
The EU Data Act bans switching charges from 12 January 2027 and asks a provider to help a customer
move to another service. DORA asks financial entities to have an exit plan for every ICT provider.
All three need the same thing from a product: a complete export in a documented, versioned format,
and a written process around it. This page covers both.

## The export format

`baukit-data-subject` defines format version 1. The JSON Schema ships in the crate as
[`schema/export-v1.schema.json`](../../rust/crates/baukit-data-subject/schema/export-v1.schema.json)
and as the `EXPORT_SCHEMA` constant, so a product and its tests read the same file.

```json
{
  "format": "baukit.data-subject.export",
  "formatVersion": "1",
  "exportedAt": "2026-12-03T10:00:00Z",
  "categories": [
    { "category": "profile", "records": [{ "id": "...", "subject": "..." }] },
    { "category": "items", "records": [{ "id": "...", "name": "..." }] },
    { "category": "consents", "records": [] }
  ]
}
```

- `format` and `formatVersion` are fixed strings. A reader rejects a version it does not know.
  A change that removes or renames a field, or changes a field's meaning, gets a new version.
  Adding a category is not a breaking change.
- `exportedAt` is the UTC time the product read the records.
- Each category name is lowercase ASCII (`a-z`, digits, `_`, `.`, `-`), starts with a letter and
  appears once. Names carry no subject data. Records are JSON objects in a stable order.

Build the document with `PortableCategory::new` or `PortableCategory::from_records` and
`PortableExport::new`. They refuse anything the schema refuses, so a serialized `PortableExport`
always validates. `PortableExport::parse` reads a document another service exported, which is the
import half of a switch.

Each part of an asynchronous export (`/api/v1/data-subject/exports`, see [Privacy](privacy.md))
has the shape of one category entry, `$defs/category` in the schema. An operator who collects all
parts of an operation can wrap them in the document above.

## What the template does

A product generated with `--auth` serves `GET /me/export`. It returns the caller's profile, items
and consent history as one format version 1 document. The route sits behind authentication, the
erasure fence and the rate limiter like every other `/me` route. Each export writes a
`data_exported` entry to the audit log first; if that fails, the route answers 503 without data. The
`consent_conformance` test creates data for two accounts, checks that the export validates against
`EXPORT_SCHEMA`, and checks that one account never sees the other's items.

## Add your own tables

The data inventory decides what the export must contain. `baukit check data-inventory` fails when a
table holds personal data and has neither an `export` route nor an `exempt` reason (see
[Compliance](compliance.md)). When you add a table with personal data:

1. Add a category name to `EXPORT_CATEGORIES` in `backend/crates/<app>-api/src/export.rs`.
2. Read the caller's rows in `export_current_user`, scoped by owner in the SQL, and add them with
   `PortableCategory::from_records`.
3. Set the table's entry in `data-inventory.toml` to `export = { route = "GET /me/export" }`.
4. Extend the export test with a row for a second account that must not appear.

Use `export = { exempt = "reason" }` only for data that is not about the person, such as
bookkeeping or hashes of erased subjects.

## Switching and exit process

Write this into the product's terms and keep it true:

- **No charges.** Exports and the switch itself cost nothing. That covers the self-service
  export, the operator export for a whole tenant, and deleting the data after the move.
- **Self-service first.** Every account can download its own data from `GET /me/export` at any
  time, with no request to support.
- **Timelines.** Answer a GDPR export request within one month (Art. 12(3)). For a customer who
  ends a contract under the Data Act, give at most two months' notice, finish the transition
  within 30 days after it, and keep the data retrievable for at least 30 days more before erasure.
- **Tenant export.** For a business customer, the operator runs the asynchronous export through the
  data subject API for each account and hands over the parts with their signed receipt, which
  lists every part's SHA-256.
- **Erasure after exit.** Once the customer confirms the import, erase the accounts. The erasure
  receipt proves it.
- **DORA exit plan.** A financial customer's exit plan names the export route, the format version
  and the schema file above, and the steps it tested.

## Reference

- [`baukit-data-subject` README](../../rust/crates/baukit-data-subject/README.md)
- [Privacy](privacy.md) for erasure, data subject requests and receipts
- [Compliance](compliance.md) for the data inventory
