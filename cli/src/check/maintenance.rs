use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

use anyhow::Result;
use regex::Regex;

use super::{CONFIG_FILE, CheckContext, Finding, Rule};
use crate::{
    compliance::inventory::{Product, product::rust_sources, sql::Schema},
    doctor_layout::symbols,
    identity::uncommented,
    rust_paths::{Imports, calls},
};

mod crate_tables;
mod image;
mod synced;

use crate_tables::{CRATE_TABLES, CrateTable, PurgeCall};
use synced::TombstoneTables;
pub(super) use synced::owner_column;

const NAME: &str = "maintenance";
const BACKEND: &str = "backend";
/// The column of a `TombstoneTable` selector that `baukit_sync` reads the owner from.
const PURGED_OWNER: &str = "owner_id";
/// The table `baukit_sync` counts revisions in. A purge locks its row of the owner.
const SYNC_COUNTERS: [&str; 2] = ["sync_revisions", "public.sync_revisions"];
const TEST_MODULE: &str = "#[cfg(test)]";
static INLINE_TEST_MODULE: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"#\[cfg\(test\)\]\s*(?:pub(?:\(\w+\))?\s+)?mod\s+\w+\s*\{"));
static TABLE_LITERAL: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r#"\.(?P<method>with|without)\s*\(\s*"(?P<table>\w+)""#));
static METHOD: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    Regex::new(r"\bfn\s+(\w+)\s*(?:<[^()]*>)?\s*\(\s*(?:&\s*(?:'\w+\s+)?)?(?:mut\s+)?self\b")
});

/// Every table whose rows expire has a purge: the tables baukit crates ship, and synced tables with
/// tombstones. `[maintenance.unpurged-tables]` in `baukit-check.toml` keeps the rows of a table and
/// says why. The API image holds the program that `maintenance.enabled` of the chart runs.
pub struct Maintenance;

impl Rule for Maintenance {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let product = Product::read(context.root)?;
        let mut code = Purging::default();
        for (_, text) in rust_sources(&context.root.join(BACKEND))? {
            code.read(&text)?;
        }
        let unpurged: BTreeMap<&str, String> = expiring_tables(&product.schema)
            .into_iter()
            .filter_map(|(table, purge)| {
                let advice = purge.missing_purge(table, &code)?;
                Some((table, advice))
            })
            .collect();
        let mut findings = findings(
            &product.migrations_dir,
            &unpurged,
            &context.config.maintenance.unpurged_tables,
        );
        findings.extend(image::findings(context.root)?);
        Ok(findings)
    }
}

enum Purge {
    Crate(&'static CrateTable),
    /// The purge of a synced table, with the column that names the owner.
    Tombstones(&'static str),
    /// Deleted rows of a product without the sync counter, which `baukit_sync` cannot purge.
    DeletedRows,
}

impl Purge {
    /// What the product has to do, or `None` when it already purges `table`.
    fn missing_purge(&self, table: &str, code: &Purging) -> Option<String> {
        if code.own.contains(table) {
            return None;
        }
        match self {
            Self::Crate(shipped) => {
                let called = shipped.calls.iter().any(|call| code.makes(call));
                let place = match shipped.calls {
                    [PurgeCall::RecurringJob(..), ..] => "recurring jobs of the product's worker",
                    _ => "product's purges",
                };
                (!called || code.dropped.contains(table))
                    .then(|| format!("add `{}` to the {place}", shipped.purge))
            }
            Self::Tombstones(_) if code.synced.contains(table) && code.purges_tombstones() => None,
            Self::Tombstones(owner) => Some(format!(
                "first make every client rebuild on a 409 `resync_required`, or a device that was offline for longer than the retention stays stuck (docs/guide/data-and-sync.md in baukit), then add `baukit_sync::purge::tombstone_purges` with a `TombstoneTable::new(\"{table}\", ...)`{} to the product's purges",
                selected_owner(owner)
            )),
            Self::DeletedRows => Some(format!(
                "add `Purges::with(\"{table}\", ...)` that deletes rows whose `deleted_at` is older than your retention to the product's purges"
            )),
        }
    }
}

/// What the selector of a `TombstoneTable` has to do when the owner column has another name than the
/// one the purge reads.
fn selected_owner(owner: &str) -> String {
    if owner == PURGED_OWNER {
        return String::new();
    }
    format!(" whose selector returns `{owner} AS {PURGED_OWNER}`")
}

/// The tables of `schema` whose rows expire.
fn expiring_tables(schema: &Schema) -> Vec<(&str, Purge)> {
    let counted = SYNC_COUNTERS
        .iter()
        .any(|table| schema.contains_key(*table));
    schema
        .iter()
        .filter_map(|(table, columns)| {
            let name = table.strip_prefix("public.").unwrap_or(table);
            let shipped = CRATE_TABLES.iter().find(|shipped| {
                shipped.table == name
                    && shipped
                        .columns
                        .iter()
                        .all(|column| columns.contains(*column))
            });
            if let Some(shipped) = shipped {
                return Some((name, Purge::Crate(shipped)));
            }
            let owner = owner_column(columns)?;
            let purge = if counted {
                Purge::Tombstones(owner)
            } else {
                Purge::DeletedRows
            };
            Some((name, purge))
        })
        .collect()
}

/// What the backend purges.
#[derive(Debug, Default)]
struct Purging {
    paths: Vec<Vec<String>>,
    methods: BTreeSet<(String, String)>,
    store_methods: StoreMethods,
    /// Tables named in `Purges::with`.
    own: BTreeSet<String>,
    synced: TombstoneTables,
    /// Tables named in `Purges::without`.
    dropped: BTreeSet<String>,
}

impl Purging {
    fn read(&mut self, text: &str) -> Result<()> {
        let text = production_code(text)?;
        let code = symbols(&text, true);
        let imports = Imports::parse(&code);
        self.store_methods.read(&code)?;
        for call in calls(&code, &imports)? {
            if !call.method {
                self.paths.push(call.path);
                continue;
            }
            if let [name] = call.path.as_slice() {
                self.store_methods.called.insert(name.clone());
            }
            for shipped in CRATE_TABLES.iter().flat_map(|table| table.calls) {
                if let PurgeCall::Method(krate, name) | PurgeCall::StoreMethod(krate, name) =
                    shipped
                    && call.path == [*name]
                    && code.contains(krate)
                {
                    self.methods
                        .insert(((*krate).to_owned(), (*name).to_owned()));
                }
            }
        }
        let literal = TABLE_LITERAL.as_ref().map_err(Clone::clone)?;
        let text = uncommented(&text, true);
        self.synced.read(&text, &code)?;
        for found in literal.captures_iter(&text) {
            let Some(table) = found.name("table") else {
                continue;
            };
            let tables = match found.name("method").map(|method| method.as_str()) {
                Some("without") => &mut self.dropped,
                _ => &mut self.own,
            };
            tables.insert(table.as_str().to_owned());
        }
        Ok(())
    }

    fn purges_tombstones(&self) -> bool {
        ["tombstone_purges", "purge_tombstones"]
            .iter()
            .any(|name| self.makes(&PurgeCall::Function("baukit_sync", name)))
    }

    fn makes(&self, call: &PurgeCall) -> bool {
        match call {
            PurgeCall::Function(krate, name) | PurgeCall::RecurringJob(krate, name) => {
                self.paths.iter().any(|path| {
                    path.first().is_some_and(|first| first == krate)
                        && path.iter().any(|segment| segment == name)
                })
            }
            PurgeCall::Method(krate, name) => self
                .methods
                .contains(&((*krate).to_owned(), (*name).to_owned())),
            PurgeCall::StoreMethod(krate, name) => {
                self.makes(&PurgeCall::Method(krate, name)) || self.store_methods.calls(krate, name)
            }
        }
    }
}

/// The method calls of the whole backend, for a store that one file builds and another one purges.
#[derive(Debug, Default)]
struct StoreMethods {
    called: BTreeSet<String>,
    /// Methods of the product itself, whose calls say nothing about a crate's store.
    defined: BTreeSet<String>,
    crates: BTreeSet<&'static str>,
}

impl StoreMethods {
    fn read(&mut self, code: &str) -> Result<()> {
        let method = METHOD.as_ref().map_err(Clone::clone)?;
        self.defined.extend(
            method
                .captures_iter(code)
                .filter_map(|found| Some(found.get(1)?.as_str().to_owned())),
        );
        for shipped in CRATE_TABLES.iter().flat_map(|table| table.calls) {
            if let PurgeCall::StoreMethod(krate, _) = shipped
                && code.contains(krate)
            {
                self.crates.insert(krate);
            }
        }
        Ok(())
    }

    fn calls(&self, krate: &str, name: &str) -> bool {
        self.crates.contains(krate) && self.called.contains(name) && !self.defined.contains(name)
    }
}

/// The text before an inline test module. Test-only items above it stay, so the code after them
/// still counts.
pub(super) fn production_code(text: &str) -> Result<String, regex::Error> {
    let module = INLINE_TEST_MODULE.as_ref().map_err(Clone::clone)?;
    let end = module.find(text).map_or(text.len(), |found| found.start());
    Ok(text.get(..end).unwrap_or(text).replace(TEST_MODULE, ""))
}

fn findings(
    migrations: &str,
    unpurged: &BTreeMap<&str, String>,
    kept: &BTreeMap<String, String>,
) -> Vec<Finding> {
    let missing = unpurged
        .iter()
        .filter(|(table, _)| !kept.contains_key(**table))
        .map(|(table, purge)| {
            Finding::error(
                NAME,
                migrations,
                format!(
                    "creates `{table}`, whose rows expire, and nothing purges it; {purge}, or keep its rows and list the table in [maintenance.unpurged-tables] of {CONFIG_FILE} with a reason"
                ),
            )
        });
    let stale = kept.iter().filter_map(|(table, reason)| {
        let problem = if reason.trim().is_empty() {
            "has no reason; say why its rows stay"
        } else if !unpurged.contains_key(table.as_str()) {
            "is purged, or is no table that needs a purge; remove the entry"
        } else {
            return None;
        };
        Some(Finding::error(
            NAME,
            CONFIG_FILE,
            format!("[maintenance.unpurged-tables] `{table}` {problem}"),
        ))
    });
    missing.chain(stale).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compliance::inventory::sql;

    fn purges(table: &str, source: &str) -> Result<bool> {
        purges_in(table, &[source])
    }

    fn purges_in(table: &str, sources: &[&str]) -> Result<bool> {
        let shipped = CRATE_TABLES.iter().find(|shipped| shipped.table == table);
        let columns = shipped.map_or(&["owner_id", "revision", "deleted_at"][..], |shipped| {
            shipped.columns
        });
        let columns = columns.iter().map(|column| (*column).to_owned()).collect();
        let schema = Schema::from([
            (table.to_owned(), columns),
            ("sync_revisions".to_owned(), ["owner_id".to_owned()].into()),
        ]);
        let mut code = Purging::default();
        for source in sources {
            code.read(source)?;
        }
        let [(name, purge)] = expiring_tables(&schema)
            .try_into()
            .map_err(|_| anyhow::anyhow!("one table"))?;
        Ok(purge.missing_purge(name, &code).is_none())
    }

    #[test]
    fn a_call_of_the_crate_purges_its_table() -> Result<()> {
        for (table, source) in [
            ("api_tokens", "fn p() { baukit_auth::purges(pool); }"),
            (
                "api_tokens",
                "use baukit_auth::purge_inactive_api_tokens as old;\nfn p() { old(pool); }",
            ),
            (
                "job_outbox",
                "use baukit_jobs::PostgresJobStore;\nfn p() { PostgresJobStore::new(pool).purges(); }",
            ),
            (
                "push_delivery_claims",
                "use baukit_push::DeliveryClaimStore;\nfn p(claims: &impl DeliveryClaimStore) { claims.purge(day, limit); }",
            ),
            (
                "oauth_states",
                "use baukit_integrations::OAuthStateStore;\nfn p(states: &impl OAuthStateStore) { states.purge_expired(now); }",
            ),
            (
                "api_tokens",
                "#[cfg(test)]\nmod tests;\n#[cfg(test)]\nconst fn name() {}\nuse baukit_auth::purge_inactive_api_tokens;\nfn p() { purge_inactive_api_tokens(pool); }",
            ),
            (
                "push_pending_receipts",
                "fn p() { Purges::new().with(\"push_pending_receipts\", f); }",
            ),
            (
                "api_tokens",
                "fn p() { baukit_auth::purges(pool).without(\"api_tokens\").with(\"api_tokens\", f); }",
            ),
            (
                "baukit_audit_entries",
                "use baukit_audit::AuditMaintenanceJob;\nfn p() { AuditMaintenanceJob::new(log); }",
            ),
            (
                "baukit_activity_entries",
                "fn p() { baukit_audit::activity_purges(log); }",
            ),
            (
                "baukit_activity_requests",
                "fn p() { baukit_audit::activity_request_purges(pool); }",
            ),
            (
                "baukit_activity_request_parts",
                "fn p() { baukit_audit::activity_request_purges(pool); }",
            ),
            (
                "platform_member_people",
                "use baukit_suite::platform::member_copy::member_sweep;\nfn p() { member_sweep(); }",
            ),
            (
                "notes",
                "const N: TombstoneTable = TombstoneTable::new(\n    \"notes\", a, b);\nfn p() { baukit_sync::purge::tombstone_purges(pool, &[N], d); }",
            ),
        ] {
            assert!(purges(table, source)?, "{table}: {source}");
        }
        Ok(())
    }

    #[test]
    fn comments_tests_other_crates_and_dropped_purges_do_not_count() -> Result<()> {
        for (table, source) in [
            ("api_tokens", "// baukit_auth::purges(pool)"),
            ("api_tokens", "fn p() { baukit_push::purges(pool); }"),
            (
                "platform_member_people",
                "fn p() { baukit_suite::platform::purges(pool); }",
            ),
            ("api_tokens", "use baukit_auth::purges;"),
            (
                "notes",
                "const N: TombstoneTable = TombstoneTable::new(\"notes\", a, b);",
            ),
            (
                "api_tokens",
                "fn p() { baukit_auth::purges(pool).without(\"api_tokens\"); }",
            ),
            (
                "api_tokens",
                "#[cfg(test)]\nmod tests { fn p() { baukit_auth::purges(pool); } }",
            ),
            (
                "baukit_activity_entries",
                "fn p() { baukit_audit::purges(log, policy); }",
            ),
            ("job_outbox", "fn p() { cache.purges(); }"),
            ("push_pending_receipts", "fn p() { cache.purge(now); }"),
            (
                "push_pending_receipts",
                "use baukit_push::DeliveryClaimStore;\nfn p(claims: &impl DeliveryClaimStore) { claims.purge(day, limit); }",
            ),
            ("notes", "// TombstoneTable::new(\"notes\", a, b)"),
            (
                "notes",
                "const N: TombstoneTable = TombstoneTable::new(\"tags\", a, b);",
            ),
        ] {
            assert!(!purges(table, source)?, "{table}: {source}");
        }
        Ok(())
    }

    #[test]
    fn a_job_store_built_in_another_file_purges_the_outbox() -> Result<()> {
        let built = "pub fn job_store(pool: PgPool) -> baukit_jobs::PostgresJobStore { x }";
        let purged =
            "fn p() { let jobs = job_store(pool); Purges::new().with_all(jobs.purges()); }";
        let own = "impl Cache { pub fn purges(&self) -> Purges { x } }";
        assert!(purges_in("job_outbox", &[purged, built])?);
        assert!(!purges_in("job_outbox", &[purged])?);
        assert!(!purges_in("job_outbox", &[built])?);
        assert!(!purges_in("job_outbox", &[purged, built, own])?);
        Ok(())
    }

    #[test]
    fn the_migrations_of_the_crates_create_every_listed_table() -> Result<()> {
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../rust/crates");
        let mut files = super::super::walk::files(&crates, |path| {
            path.extension().is_some_and(|extension| extension == "sql")
                && path
                    .parent()
                    .is_some_and(|parent| parent.ends_with("migrations"))
        })?;
        files.sort();
        let mut schema = Schema::new();
        for file in files {
            sql::apply(&mut schema, &std::fs::read_to_string(&file)?)
                .map_err(|error| anyhow::anyhow!("{}: {error}", file.display()))?;
        }
        let expiring = expiring_tables(&schema);
        let found: BTreeSet<&str> = expiring.iter().map(|(table, _)| *table).collect();
        for shipped in &CRATE_TABLES {
            assert!(found.contains(shipped.table), "{}", shipped.table);
        }
        Ok(())
    }

    #[test]
    fn a_table_of_the_product_with_the_name_of_a_crate_table_needs_no_purge() {
        let columns = ["id", "tenant_id", "state_hash", "provider", "expires_at"];
        let schema = Schema::from([("oauth_states".to_owned(), columns.map(str::to_owned).into())]);
        assert!(expiring_tables(&schema).is_empty());
    }

    #[test]
    fn deleted_rows_without_a_sync_counter_need_a_purge_of_the_product() -> Result<()> {
        let columns = ["user_id", "revision", "deleted_at"].map(str::to_owned);
        let schema = Schema::from([("notes".to_owned(), columns.into())]);
        let [(name, purge)] = expiring_tables(&schema)
            .try_into()
            .map_err(|_| anyhow::anyhow!("one table"))?;
        let mut code = Purging::default();
        code.read("const N: TombstoneTable = TombstoneTable::new(\"notes\", a, b);\nfn p() { baukit_sync::purge::tombstone_purges(pool, &[N], d); }")?;
        let advice = purge.missing_purge(name, &code).unwrap_or_default();
        assert!(
            advice.contains("add `Purges::with(\"notes\", ...)`"),
            "{advice}"
        );
        assert!(!advice.contains("TombstoneTable"), "{advice}");
        code.read("fn p() { Purges::new().with(\"notes\", f); }")?;
        assert_eq!(purge.missing_purge(name, &code), None);
        Ok(())
    }

    #[test]
    fn a_soft_deleted_table_without_a_revision_is_no_synced_table() {
        let columns = ["owner_id", "deleted_at"].map(str::to_owned).into();
        let schema = Schema::from([("notes".to_owned(), columns)]);
        assert!(expiring_tables(&schema).is_empty());
    }
}
