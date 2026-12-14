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

const NAME: &str = "maintenance";
const BACKEND: &str = "backend";
const TEST_MODULE: &str = "#[cfg(test)]";
static INLINE_TEST_MODULE: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r"#\[cfg\(test\)\]\s*(?:pub(?:\(\w+\))?\s+)?mod\s+\w+\s*\{"));
const TOMBSTONE_COLUMNS: [&str; 3] = ["owner_id", "revision", "deleted_at"];
static TABLE_LITERAL: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    Regex::new(
        r#"(?:\.(?P<method>with|without)|TombstoneTable\s*::\s*new)\s*\(\s*"(?P<table>\w+)""#,
    )
});

/// Every table whose rows expire has a purge: the tables baukit crates ship, and synced tables with
/// tombstones. `[maintenance.unpurged-tables]` in `baukit-check.toml` keeps the rows of a table and
/// says why.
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
        Ok(findings(
            &product.migrations_dir,
            &unpurged,
            &context.config.maintenance.unpurged_tables,
        ))
    }
}

/// A call that purges a table, by itself or as part of a list of purges.
enum PurgeCall {
    /// A path that starts with the crate and contains the name.
    Function(&'static str, &'static str),
    /// A method call in a file that names the crate or the port.
    Method(&'static str, &'static str),
}

struct CrateTable {
    table: &'static str,
    /// The call a finding asks for.
    purge: &'static str,
    calls: &'static [PurgeCall],
}

const CRATE_TABLES: [CrateTable; 11] = [
    CrateTable {
        table: "baukit_auth_browser_sessions",
        purge: "baukit_auth::purges",
        calls: &[
            PurgeCall::Function("baukit_auth", "purges"),
            PurgeCall::Function("baukit_auth", "purge_browser_sessions"),
        ],
    },
    CrateTable {
        table: "api_tokens",
        purge: "baukit_auth::purges",
        calls: &[
            PurgeCall::Function("baukit_auth", "purges"),
            PurgeCall::Function("baukit_auth", "purge_inactive_api_tokens"),
        ],
    },
    CrateTable {
        table: "job_outbox",
        purge: "baukit_jobs::PostgresJobStore::purges",
        calls: &[
            PurgeCall::Method("baukit_jobs", "purges"),
            PurgeCall::Method("baukit_jobs", "cleanup_terminal_jobs"),
        ],
    },
    CrateTable {
        table: "push_delivery_claims",
        purge: "baukit_push::purges",
        calls: &[
            PurgeCall::Function("baukit_push", "purges"),
            PurgeCall::Function("baukit_push", "purge_delivery_claims"),
            PurgeCall::Method("DeliveryClaimStore", "purge"),
        ],
    },
    CrateTable {
        table: "push_pending_receipts",
        purge: "baukit_push::purges",
        calls: &[
            PurgeCall::Function("baukit_push", "purges"),
            PurgeCall::Method("PendingReceiptStore", "purge"),
        ],
    },
    CrateTable {
        table: "oauth_states",
        purge: "baukit_integrations::oauth_state::postgres::purges",
        calls: &[
            PurgeCall::Function("baukit_integrations", "purges"),
            PurgeCall::Method("OAuthStateStore", "purge_expired"),
        ],
    },
    CrateTable {
        table: "oauth_states_used",
        purge: "baukit_integrations::oauth_state::postgres::purges",
        calls: &[
            PurgeCall::Function("baukit_integrations", "purges"),
            PurgeCall::Method("OAuthStateStore", "purge_expired"),
        ],
    },
    CrateTable {
        table: "platform_inbound_receipts",
        purge: "baukit_suite::platform::purges",
        calls: &[
            PurgeCall::Function("baukit_suite", "purges"),
            PurgeCall::Method("baukit_suite", "purge_received_before"),
        ],
    },
    CrateTable {
        table: "data_subject_operations",
        purge: "baukit_data_subject::purges",
        calls: &[
            PurgeCall::Function("baukit_data_subject", "purges"),
            PurgeCall::Method("baukit_data_subject", "purge_expired"),
        ],
    },
    CrateTable {
        table: "data_subject_export_parts",
        purge: "baukit_data_subject::purges",
        calls: &[
            PurgeCall::Function("baukit_data_subject", "purges"),
            PurgeCall::Method("baukit_data_subject", "purge_expired"),
        ],
    },
    CrateTable {
        table: "baukit_audit_entries",
        purge: "baukit_audit::purges",
        calls: &[
            PurgeCall::Function("baukit_audit", "purges"),
            PurgeCall::Function("baukit_audit", "AuditMaintenanceJob"),
        ],
    },
];

enum Purge {
    Crate(&'static CrateTable),
    Tombstones,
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
                (!called || code.dropped.contains(table))
                    .then(|| format!("add `{}` to the product's purges", shipped.purge))
            }
            Self::Tombstones if code.synced.contains(table) && code.purges_tombstones() => None,
            Self::Tombstones => Some(format!(
                "first make every client rebuild on a 409 `resync_required`, or a device that was offline for longer than the retention stays stuck (docs/guide/data-and-sync.md in baukit), then add `baukit_sync::purge::tombstone_purges` with a `TombstoneTable::new(\"{table}\", ...)` to the product's purges"
            )),
        }
    }
}

/// The tables of `schema` whose rows expire.
fn expiring_tables(schema: &Schema) -> Vec<(&str, Purge)> {
    schema
        .iter()
        .filter_map(|(table, columns)| {
            let name = table.strip_prefix("public.").unwrap_or(table);
            if let Some(shipped) = CRATE_TABLES.iter().find(|shipped| shipped.table == name) {
                return Some((name, Purge::Crate(shipped)));
            }
            TOMBSTONE_COLUMNS
                .iter()
                .all(|column| columns.contains(*column))
                .then_some((name, Purge::Tombstones))
        })
        .collect()
}

/// What the backend purges.
#[derive(Debug, Default)]
struct Purging {
    paths: Vec<Vec<String>>,
    methods: BTreeSet<(String, String)>,
    /// Tables named in `Purges::with`.
    own: BTreeSet<String>,
    /// Tables named in `TombstoneTable::new`.
    synced: BTreeSet<String>,
    /// Tables named in `Purges::without`.
    dropped: BTreeSet<String>,
}

impl Purging {
    fn read(&mut self, text: &str) -> Result<()> {
        let text = production_code(text)?;
        let code = symbols(&text, true);
        let imports = Imports::parse(&code);
        for call in calls(&code, &imports)? {
            if !call.method {
                self.paths.push(call.path);
                continue;
            }
            for shipped in CRATE_TABLES.iter().flat_map(|table| table.calls) {
                if let PurgeCall::Method(krate, name) = shipped
                    && call.path == [*name]
                    && code.contains(krate)
                {
                    self.methods
                        .insert(((*krate).to_owned(), (*name).to_owned()));
                }
            }
        }
        let literal = TABLE_LITERAL.as_ref().map_err(Clone::clone)?;
        for found in literal.captures_iter(&uncommented(&text, true)) {
            let Some(table) = found.name("table") else {
                continue;
            };
            let tables = match found.name("method").map(|method| method.as_str()) {
                Some("without") => &mut self.dropped,
                Some(_) => &mut self.own,
                None => &mut self.synced,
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
            PurgeCall::Function(krate, name) => self.paths.iter().any(|path| {
                path.first().is_some_and(|first| first == krate)
                    && path.iter().any(|segment| segment == name)
            }),
            PurgeCall::Method(krate, name) => self
                .methods
                .contains(&((*krate).to_owned(), (*name).to_owned())),
        }
    }
}

/// The text before an inline test module. Test-only items above it stay, so the code after them
/// still counts.
fn production_code(text: &str) -> Result<String, regex::Error> {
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

    fn purges(table: &str, source: &str) -> Result<bool> {
        let columns = TOMBSTONE_COLUMNS.map(str::to_owned).into();
        let schema = Schema::from([(table.to_owned(), columns)]);
        let mut code = Purging::default();
        code.read(source)?;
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
    fn a_soft_deleted_table_without_a_revision_is_no_synced_table() {
        let columns = ["owner_id", "deleted_at"].map(str::to_owned).into();
        let schema = Schema::from([("notes".to_owned(), columns)]);
        assert!(expiring_tables(&schema).is_empty());
    }
}
