//! TimescaleDB runs the policies of a hypertable or continuous aggregate as its owner and starts no
//! job for a role that cannot log in. `ALTER TABLE ... OWNER TO` moves the policy jobs along and
//! reports nothing, so the data stays past its retention time.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::LazyLock,
};

use anyhow::Result;
use regex::Regex;

use super::{
    NAME,
    table_grants::{changing_statements, unqualified},
};
use crate::{
    check::Finding,
    compliance::inventory::{product::migrations, sql::statements},
};

const RETENTION: &str = "retention";
const COLUMNSTORE: &str = "columnstore";
const COMPACTION: &str = "compaction";
const REORDER: &str = "reorder";
const REFRESH: &str = "refresh";

type Pattern = LazyLock<Result<Regex, regex::Error>>;

/// Other statements hold such SQL only as text or run it later, such as the body of a function.
static READ: Pattern = LazyLock::new(|| {
    Regex::new(
        r"(?is)^(?:DO|SELECT|CALL|UPDATE|ALTER|DROP|REASSIGN|CREATE\s+(?:TABLE|ROLE|USER))\b",
    )
});
static ROLE: Pattern = LazyLock::new(|| {
    Regex::new(r#"(?is)\b(?:CREATE|ALTER)\s+(?:ROLE|USER)\s+(?P<role>[\w"%]+)(?P<options>[^;]*)"#)
});
static LOGIN_OPTION: Pattern = LazyLock::new(|| Regex::new(r"(?i)\b(?:LOGIN|NOLOGIN|RENAME)\b"));
static CREATE_HYPERTABLE: Pattern = LazyLock::new(|| {
    Regex::new(
        r#"(?is)\bCREATE\s+TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?(?P<table>[\w."]+).*\bWITH\s*\((?P<options>[^)]*\b(?:tsdb|timescaledb)\.hypertable\b[^)]*)\)"#,
    )
});
static COLUMNSTORE_OFF: Pattern =
    LazyLock::new(|| Regex::new(r"(?i)\bcolumnstore\s*=\s*'?(?:false|off|no|0)\b"));
static OWNER: Pattern = LazyLock::new(|| {
    Regex::new(
        r#"(?is)\bALTER\s+(?:TABLE|(?:MATERIALIZED\s+)?VIEW)\s+(?:IF\s+EXISTS\s+)?(?:ONLY\s+)?(?P<table>\S+)[^;]*?\bOWNER\s+TO\s+(?P<role>[\w"%]+)"#,
    )
});
static MOVE: Pattern = LazyLock::new(|| {
    Regex::new(
        r#"(?is)\bALTER\s+(?:TABLE|(?:MATERIALIZED\s+)?VIEW)\s+(?:IF\s+EXISTS\s+)?(?P<table>[\w."]+)\s+(?:RENAME\s+TO\s+(?P<name>[\w"]+)|SET\s+SCHEMA\b)"#,
    )
});
static REASSIGN: Pattern =
    LazyLock::new(|| Regex::new(r"(?is)\bREASSIGN\s+OWNED\s+BY\s+(?P<roles>.+?)\s+TO\b"));
static DROP: Pattern = LazyLock::new(|| {
    Regex::new(
        r#"(?is)\bDROP\s+(?:TABLE|MATERIALIZED\s+VIEW)\s+(?:IF\s+EXISTS\s+)?(?P<tables>[\w.",\s]+)"#,
    )
});
static POLICY: Pattern = LazyLock::new(|| {
    Regex::new(
        r"(?is)\b(?P<verb>add|remove)_(?P<kind>retention|compression|columnstore|compaction|reorder|continuous_aggregate)_policy\s*\(\s*(?:(?:relation|hypertable|continuous_aggregate)\s*(?:=>|:=)\s*)?(?:'(?P<table>[^']+)')?",
    )
});
static JOB_OWNER: Pattern =
    LazyLock::new(|| Regex::new(r"(?is)\bUPDATE\s+_timescaledb_\w+\.bgw_job\b"));

pub(super) fn findings(root: &Path) -> Result<Vec<Finding>> {
    let mut owners = Owners::default();
    for (path, text) in migrations(root)? {
        for statement in statements(&text) {
            owners.apply(&path, &statement)?;
        }
    }
    Ok(owners.into_findings())
}

/// What the migrations leave behind: roles without a login, table owners and policies.
#[derive(Default)]
struct Owners {
    without_login: BTreeSet<String>,
    /// The owner of a table and the migration that set it.
    tables: BTreeMap<String, (String, String)>,
    policies: BTreeMap<String, BTreeSet<&'static str>>,
}

impl Owners {
    fn apply(&mut self, path: &str, statement: &str) -> Result<()> {
        if !READ.as_ref()?.is_match(statement) {
            return Ok(());
        }
        for part in changing_statements(statement) {
            self.roles(&part)?;
            self.new_hypertable(&part)?;
            self.change_policies(&part)?;
            self.change_owner(path, &part)?;
            self.move_or_drop(&part)?;
        }
        Ok(())
    }

    fn roles(&mut self, part: &str) -> Result<()> {
        let Some(found) = ROLE.as_ref()?.captures(part) else {
            return Ok(());
        };
        let Some(option) = LOGIN_OPTION.as_ref()?.find(&found["options"]) else {
            return Ok(());
        };
        let role = unqualified(&found["role"]);
        if option.as_str().eq_ignore_ascii_case("NOLOGIN") {
            self.without_login.insert(role);
        } else if is_name(&role) {
            self.without_login.remove(&role);
        } else {
            self.without_login.clear();
        }
        Ok(())
    }

    /// Since 2.23 `CREATE TABLE ... WITH (tsdb.hypertable)` adds a columnstore policy by itself.
    fn new_hypertable(&mut self, part: &str) -> Result<()> {
        if let Some(found) = CREATE_HYPERTABLE.as_ref()?.captures(part)
            && !COLUMNSTORE_OFF.as_ref()?.is_match(&found["options"])
        {
            self.policies
                .entry(unqualified(&found["table"]))
                .or_default()
                .insert(COLUMNSTORE);
        }
        Ok(())
    }

    fn change_policies(&mut self, part: &str) -> Result<()> {
        for found in POLICY.as_ref()?.captures_iter(part) {
            let kind = policy_kind(&found["kind"]);
            let table = found.name("table").map(|name| unqualified(name.as_str()));
            let adds = found["verb"].eq_ignore_ascii_case("add");
            match table {
                Some(table) if adds => {
                    self.policies.entry(table).or_default().insert(kind);
                }
                Some(table) => {
                    if let Some(kinds) = self.policies.get_mut(&table) {
                        kinds.remove(kind);
                    }
                }
                None if adds => {}
                None => self.policies.values_mut().for_each(|kinds| {
                    kinds.remove(kind);
                }),
            }
        }
        if JOB_OWNER.as_ref()?.is_match(part) {
            self.policies.clear();
        }
        Ok(())
    }

    fn change_owner(&mut self, path: &str, part: &str) -> Result<()> {
        if let Some(found) = REASSIGN.as_ref()?.captures(part) {
            let roles: BTreeSet<String> = found["roles"].split(',').map(unqualified).collect();
            self.tables.retain(|_, (owner, _)| !roles.contains(owner));
        }
        let Some(found) = OWNER.as_ref()?.captures(part) else {
            return Ok(());
        };
        let table = unqualified(&found["table"]);
        let role = unqualified(&found["role"]);
        if is_name(&table) {
            self.tables.insert(table, (role, path.to_owned()));
        } else if !self.without_login.contains(&role) {
            self.tables.clear();
        }
        Ok(())
    }

    fn move_or_drop(&mut self, part: &str) -> Result<()> {
        if let Some(found) = MOVE.as_ref()?.captures(part) {
            let table = unqualified(&found["table"]);
            let owner = self.tables.remove(&table);
            let policies = self.policies.remove(&table);
            if let Some(name) = found.name("name") {
                let name = renamed(&table, &unqualified(name.as_str()));
                self.tables.extend(owner.map(|owner| (name.clone(), owner)));
                self.policies.extend(policies.map(|kinds| (name, kinds)));
            }
        }
        if let Some(found) = DROP.as_ref()?.captures(part) {
            for table in found["tables"].split(',') {
                let table = unqualified(table.split_whitespace().next().unwrap_or_default());
                self.tables.remove(&table);
                self.policies.remove(&table);
            }
        }
        Ok(())
    }

    fn into_findings(self) -> Vec<Finding> {
        let Self {
            without_login,
            tables,
            policies,
        } = self;
        tables
            .iter()
            .filter(|(_, (owner, _))| without_login.contains(owner))
            .filter_map(|(table, (owner, path))| {
                let kinds = policies.get(table).filter(|kinds| !kinds.is_empty())?;
                let kinds = kinds.iter().copied().collect::<Vec<_>>().join(", ");
                Some(Finding::error(
                    NAME,
                    path.as_str(),
                    format!(
                        "`{table}` belongs to `{owner}`, a `NOLOGIN` role, and TimescaleDB starts no policy job for such an owner ({kinds}); keep an owner that may log in, or remove the policy and add its job with `add_job` as a role that may"
                    ),
                ))
            })
            .collect()
    }
}

/// `add_compression_policy` is the older name of `add_columnstore_policy`.
fn policy_kind(name: &str) -> &'static str {
    match name.to_lowercase().as_str() {
        "retention" => RETENTION,
        "compaction" => COMPACTION,
        "reorder" => REORDER,
        "continuous_aggregate" => REFRESH,
        _ => COLUMNSTORE,
    }
}

/// Whether `text` is a name and no placeholder of a statement that a `DO` block puts together.
fn is_name(text: &str) -> bool {
    text.chars()
        .all(|character| character.is_alphanumeric() || matches!(character, '_' | '.'))
}

fn renamed(table: &str, name: &str) -> String {
    table
        .rsplit_once('.')
        .map_or_else(|| name.to_owned(), |(schema, _)| format!("{schema}.{name}"))
}

#[cfg(test)]
mod tests {
    use anyhow::Result;

    use super::{Owners, statements};

    const ROLES: &str = "DO $$ BEGIN
            IF to_regrole('shop_owner') IS NULL THEN CREATE ROLE shop_owner NOLOGIN; END IF;
        END $$;
        GRANT shop_owner TO CURRENT_USER;";
    const HYPERTABLE: &str = "CREATE TABLE readings (time timestamptz NOT NULL, value int);
        SELECT create_hypertable('readings', by_range('time'));
        SELECT add_retention_policy('readings', INTERVAL '30 days', if_not_exists => TRUE);";
    const HAND_OVER: &str = "ALTER TABLE public.readings OWNER TO shop_owner;";

    fn messages(migrations: &[&str]) -> Result<Vec<String>> {
        let mut owners = Owners::default();
        for (number, text) in migrations.iter().enumerate() {
            for statement in statements(text) {
                owners.apply(&format!("{number}.sql"), &statement)?;
            }
        }
        Ok(owners
            .into_findings()
            .iter()
            .map(ToString::to_string)
            .collect())
    }

    fn assert_silent(migrations: &[&str]) -> Result<()> {
        let messages = messages(migrations)?;
        assert!(messages.is_empty(), "{migrations:?}: {messages:?}");
        Ok(())
    }

    fn assert_found(migrations: &[&str], expected: &str) -> Result<()> {
        let messages = messages(migrations)?;
        assert_eq!(messages.len(), 1, "{migrations:?}: {messages:?}");
        assert!(messages[0].contains(expected), "{messages:?}");
        Ok(())
    }

    #[test]
    fn a_policy_of_an_owner_without_login_is_a_finding() -> Result<()> {
        let messages = messages(&[ROLES, HYPERTABLE, HAND_OVER])?;
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(messages[0].contains("2.sql"), "{messages:?}");
        assert!(messages[0].contains("`readings` belongs to `shop_owner`"));
        assert!(messages[0].contains("(retention)"));
        Ok(())
    }

    #[test]
    fn every_policy_function_counts() -> Result<()> {
        for (policy, kind) in [
            (
                "SELECT add_compression_policy('m', INTERVAL '7 days')",
                "columnstore",
            ),
            (
                "CALL add_columnstore_policy('m', after => INTERVAL '7 days')",
                "columnstore",
            ),
            ("SELECT add_reorder_policy('m', 'm_time_idx')", "reorder"),
            (
                "SELECT add_compaction_policy(hypertable => 'm')",
                "compaction",
            ),
            (
                "SELECT public.add_retention_policy(relation => 'public.m', drop_after => INTERVAL '1 day')",
                "retention",
            ),
        ] {
            assert_found(
                &[
                    ROLES,
                    policy,
                    "ALTER TABLE IF EXISTS m OWNER TO \"shop_owner\";",
                ],
                &format!("({kind})"),
            )?;
        }
        assert_found(
            &[
                ROLES,
                "SELECT add_continuous_aggregate_policy('m_hourly', INTERVAL '3 days', INTERVAL '1 hour', INTERVAL '1 hour');
                 ALTER MATERIALIZED VIEW m_hourly OWNER TO shop_owner;",
            ],
            "(refresh)",
        )
    }

    #[test]
    fn a_hypertable_created_with_options_has_a_columnstore_policy() -> Result<()> {
        let table = |options: &str| {
            format!(
                "CREATE TABLE readings (time timestamptz NOT NULL, value numeric(4, 2)) WITH ({options});"
            )
        };
        assert_found(
            &[
                ROLES,
                &table("tsdb.hypertable, tsdb.partition_column='time'"),
                HAND_OVER,
            ],
            "(columnstore)",
        )?;
        assert_silent(&[
            ROLES,
            &table("timescaledb.hypertable, timescaledb.columnstore=false"),
            HAND_OVER,
        ])?;
        assert_silent(&[ROLES, &table("fillfactor=70"), HAND_OVER])
    }

    #[test]
    fn jobs_handed_to_a_login_pass() -> Result<()> {
        assert_silent(&[
            ROLES,
            HYPERTABLE,
            HAND_OVER,
            "SELECT remove_retention_policy('readings');
             SELECT add_job('_timescaledb_functions.policy_retention', INTERVAL '1 day', '{}');",
        ])?;
        assert_silent(&[
            ROLES,
            HYPERTABLE,
            HAND_OVER,
            "DO $$ DECLARE policy RECORD; BEGIN
                FOR policy IN SELECT hypertable FROM jobs LOOP
                    PERFORM remove_retention_policy(policy.hypertable);
                    PERFORM add_job('_timescaledb_functions.policy_retention', INTERVAL '1 day');
                END LOOP;
            END $$;",
        ])?;
        assert_silent(&[
            ROLES,
            HYPERTABLE,
            HAND_OVER,
            "UPDATE _timescaledb_catalog.bgw_job SET owner = 'app' WHERE id >= 1000;",
        ])?;
        assert_found(
            &[
                ROLES,
                HYPERTABLE,
                HAND_OVER,
                "-- SELECT remove_retention_policy('readings');",
            ],
            "(retention)",
        )
    }

    #[test]
    fn an_owner_that_may_log_in_passes() -> Result<()> {
        for repair in [
            "ALTER ROLE shop_owner LOGIN;",
            "ALTER ROLE shop_owner WITH LOGIN PASSWORD 'x';",
            "ALTER TABLE readings OWNER TO app;",
            "ALTER TABLE readings OWNER TO CURRENT_USER;",
            "REASSIGN OWNED BY shop_owner TO app;",
            "DO $$ BEGIN EXECUTE format('ALTER TABLE %I OWNER TO app', 'readings'); END $$;",
            "DROP TABLE IF EXISTS other, readings CASCADE;",
        ] {
            assert_silent(&[ROLES, HYPERTABLE, HAND_OVER, repair])?;
        }
        Ok(())
    }

    #[test]
    fn a_renamed_table_keeps_its_owner_and_policies() -> Result<()> {
        assert_found(
            &[
                ROLES,
                HYPERTABLE,
                HAND_OVER,
                "ALTER TABLE readings RENAME TO samples;",
            ],
            "`samples` belongs to `shop_owner`",
        )
    }

    #[test]
    fn what_the_migrations_do_not_tell_is_no_finding() -> Result<()> {
        let unreadable =
            "DO $$ BEGIN EXECUTE format('ALTER TABLE %I OWNER TO shop_owner', name); END $$;";
        assert_silent(&[HYPERTABLE, HAND_OVER])?;
        assert_silent(&["CREATE ROLE shop_owner;", HYPERTABLE, HAND_OVER])?;
        assert_silent(&[ROLES, HYPERTABLE, unreadable])?;
        assert_silent(&[ROLES, "CREATE TABLE readings (value int);", HAND_OVER])?;
        assert_silent(&[
            ROLES,
            HYPERTABLE,
            "CREATE FUNCTION later() RETURNS void LANGUAGE sql AS $$ ALTER TABLE readings OWNER TO shop_owner; $$;
             COMMENT ON TABLE readings IS 'ALTER TABLE readings OWNER TO shop_owner';",
        ])
    }
}
