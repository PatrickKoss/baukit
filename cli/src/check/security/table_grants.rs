//! A migration that gives a login rights on every table also gives it the tables whose rows only
//! the owner may change: the migration history, the audit trail and the consent records. The tables of
//! the audit archive belong to the login of its job, which gets its rights by a grant that names them.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::LazyLock,
};

use anyhow::Result;
use regex::Regex;

use super::NAME;
use crate::{
    check::Finding,
    compliance::inventory::{product::migrations, sql::statements},
};

const MIGRATION_HISTORY: &str = "_sqlx_migrations";
const PRIVILEGES: [&str; 5] = ["SELECT", "INSERT", "UPDATE", "DELETE", "TRUNCATE"];
const ALL_TABLES: &str = "ALL TABLES";
const DEFAULT_SCHEMA: &str = "public.";

const EVERY_CHANGE: [&str; 4] = ["INSERT", "UPDATE", "DELETE", "TRUNCATE"];
const ARCHIVE_JOB: &str =
    ", then grant the login of the archive job the rights it needs in a grant that names the table";

struct Guarded {
    table: &'static str,
    refused: &'static [&'static str],
    /// The refused rights that a grant may still give when it names the table.
    by_name: &'static [&'static str],
    keep: &'static str,
}

const GUARDED: [Guarded; 9] = [
    Guarded {
        table: MIGRATION_HISTORY,
        refused: &EVERY_CHANGE,
        by_name: &[],
        keep: "",
    },
    Guarded {
        table: "baukit_audit_entries",
        refused: &["UPDATE", "TRUNCATE"],
        by_name: &[],
        keep: " and, for the audit purge, grant `UPDATE (payload)`",
    },
    Guarded {
        table: "baukit_audit_heads",
        refused: &["DELETE", "TRUNCATE"],
        by_name: &[],
        keep: "",
    },
    Guarded {
        table: "consent_records",
        refused: &["UPDATE", "TRUNCATE"],
        by_name: &[],
        keep: "",
    },
    Guarded {
        table: "baukit_audit_archive_chains",
        refused: &EVERY_CHANGE,
        by_name: &["UPDATE"],
        keep: ARCHIVE_JOB,
    },
    Guarded {
        table: "baukit_audit_archive_segments",
        refused: &EVERY_CHANGE,
        by_name: &["INSERT", "UPDATE", "DELETE"],
        keep: ARCHIVE_JOB,
    },
    Guarded {
        table: "baukit_audit_archive_objects",
        refused: &EVERY_CHANGE,
        by_name: &["INSERT", "UPDATE", "DELETE"],
        keep: ARCHIVE_JOB,
    },
    Guarded {
        table: "baukit_audit_archived_consents",
        refused: &EVERY_CHANGE,
        by_name: &["INSERT", "UPDATE", "DELETE"],
        keep: ARCHIVE_JOB,
    },
    Guarded {
        table: "baukit_audit_archive_owners",
        refused: &EVERY_CHANGE,
        by_name: &["INSERT", "UPDATE"],
        keep: ARCHIVE_JOB,
    },
];

static CREATE_TABLE: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    Regex::new(r#"(?is)^CREATE\s+TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?(?P<table>[\w."]+)"#)
});
static CHANGE: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    Regex::new(
        r"(?is)(?P<defaults>\bALTER\s+DEFAULT\s+PRIVILEGES\b.*?)?\b(?P<verb>GRANT|REVOKE)\s+(?P<privileges>[\w\s,()]+?)\s+ON\s+(?:TABLE\s+)?(?P<objects>.+?)\s+(?:TO|FROM)\s+(?P<roles>[^';]+)",
    )
});
static ROLE_SUFFIX: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    Regex::new(r"(?is)\s+(?:WITH\s+GRANT\s+OPTION|GRANTED\s+BY|CASCADE|RESTRICT)\b.*$")
});

pub(super) fn findings(root: &Path) -> Result<Vec<Finding>> {
    let mut grants = Grants::default();
    for (path, text) in migrations(root)? {
        for statement in statements(&text) {
            grants.apply(&path, &statement)?;
        }
    }
    Ok(grants.into_findings())
}

/// The rights that the migrations leave on the guarded tables.
struct Grants {
    tables: BTreeSet<&'static str>,
    defaults: BTreeMap<String, BTreeSet<&'static str>>,
    /// Table and role, with each right and the migration that gave it.
    rights: BTreeMap<(&'static str, String), BTreeMap<&'static str, String>>,
}

impl Default for Grants {
    fn default() -> Self {
        Self {
            tables: BTreeSet::from([MIGRATION_HISTORY]),
            defaults: BTreeMap::new(),
            rights: BTreeMap::new(),
        }
    }
}

impl Grants {
    fn apply(&mut self, path: &str, statement: &str) -> Result<()> {
        if let Some(created) = CREATE_TABLE.as_ref()?.captures(statement) {
            self.create(path, &created["table"]);
            return Ok(());
        }
        for part in changing_statements(statement) {
            if let Some(change) = Change::parse(&part)? {
                self.change(path, &change);
            }
        }
        Ok(())
    }

    fn create(&mut self, path: &str, name: &str) {
        let Some(guarded) = guarded(name) else {
            return;
        };
        if !self.tables.insert(guarded.table) {
            return;
        }
        for (role, privileges) in &self.defaults {
            let rights = self
                .rights
                .entry((guarded.table, role.clone()))
                .or_default();
            rights.extend(
                privileges
                    .iter()
                    .map(|privilege| (*privilege, path.to_owned())),
            );
        }
    }

    fn change(&mut self, path: &str, change: &Change) {
        for role in &change.roles {
            if change.defaults {
                let defaults = self.defaults.entry(role.clone()).or_default();
                if change.grants {
                    defaults.extend(&change.privileges);
                } else {
                    defaults.retain(|privilege| !change.privileges.contains(privilege));
                }
                continue;
            }
            for table in self.tables.iter().filter(|table| change.covers(table)) {
                let rights = self.rights.entry((table, role.clone())).or_default();
                if change.grants {
                    let accepted = change.accepted_on(table);
                    for privilege in change
                        .privileges
                        .iter()
                        .filter(|privilege| !accepted.contains(privilege))
                    {
                        rights.insert(privilege, path.to_owned());
                    }
                } else {
                    rights.retain(|privilege, _| !change.privileges.contains(privilege));
                }
            }
        }
    }

    fn into_findings(self) -> Vec<Finding> {
        self.rights
            .into_iter()
            .filter_map(|((table, role), rights)| {
                let guarded = guarded(table)?;
                let held: Vec<&str> = guarded
                    .refused
                    .iter()
                    .copied()
                    .filter(|privilege| rights.contains_key(privilege))
                    .collect();
                let path = held.last().and_then(|privilege| rights.get(privilege))?;
                let held = held.join(", ");
                Some(Finding::error(
                    NAME,
                    path.as_str(),
                    format!(
                        "the login `{role}` gets {held} on `{table}`, whose rows only the owner of the tables may change this way; revoke {held} on it in a migration{}",
                        guarded.keep
                    ),
                ))
            })
            .collect()
    }
}

/// One `GRANT` or `REVOKE` of rights on whole tables.
struct Change {
    defaults: bool,
    grants: bool,
    privileges: BTreeSet<&'static str>,
    objects: String,
    roles: Vec<String>,
}

impl Change {
    fn parse(statement: &str) -> Result<Option<Self>> {
        let Some(found) = CHANGE.as_ref()?.captures(statement) else {
            return Ok(None);
        };
        let defaults = found.name("defaults").is_some();
        let objects = found["objects"].to_uppercase();
        if defaults && objects != "TABLES" {
            return Ok(None);
        }
        let roles = ROLE_SUFFIX.as_ref()?.replace(&found["roles"], "");
        Ok(Some(Self {
            defaults,
            grants: found["verb"].eq_ignore_ascii_case("GRANT"),
            privileges: whole_table_privileges(&found["privileges"]),
            objects: objects.split_whitespace().collect::<Vec<_>>().join(" "),
            roles: roles
                .split(',')
                .map(|role| role.trim().trim_matches('"').to_owned())
                .collect(),
        }))
    }

    /// The refused rights that this change may give on `table`.
    fn accepted_on(&self, table: &str) -> &'static [&'static str] {
        guarded(table)
            .filter(|_| !self.names_every_table())
            .map_or(&[], |guarded| guarded.by_name)
    }

    fn names_every_table(&self) -> bool {
        self.objects.starts_with(ALL_TABLES)
    }

    fn covers(&self, table: &str) -> bool {
        self.names_every_table()
            || self
                .objects
                .split(',')
                .any(|object| unqualified(object).eq_ignore_ascii_case(table))
    }
}

/// `statement` itself, or for a `DO` block each statement of its body.
pub(super) fn changing_statements(statement: &str) -> Vec<String> {
    let body = statement
        .get(..2)
        .filter(|start| start.eq_ignore_ascii_case("DO"))
        .and_then(|_| dollar_quoted(statement));
    body.map_or_else(|| vec![statement.to_owned()], statements)
}

fn dollar_quoted(text: &str) -> Option<&str> {
    let (_, tagged) = text.split_once('$')?;
    let (tag, body) = tagged.split_once('$')?;
    body.rsplit_once(&format!("${tag}$")).map(|(body, _)| body)
}

/// A privilege with a column list, such as `UPDATE (payload)`, is no right on the whole table.
fn whole_table_privileges(text: &str) -> BTreeSet<&'static str> {
    let mut whole = String::new();
    let mut depth = 0_usize;
    for character in text.to_uppercase().chars() {
        match character {
            '(' => {
                depth += 1;
                whole.push_str(" COLUMNS ");
            }
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => whole.push(character),
            _ => {}
        }
    }
    let named: BTreeSet<&str> = whole.split(',').map(str::trim).collect();
    PRIVILEGES
        .into_iter()
        .filter(|privilege| {
            named.contains(privilege) || named.contains("ALL") || named.contains("ALL PRIVILEGES")
        })
        .collect()
}

fn guarded(table: &str) -> Option<&'static Guarded> {
    let name = unqualified(table);
    GUARDED
        .iter()
        .find(|guarded| guarded.table.eq_ignore_ascii_case(&name))
}

pub(super) fn unqualified(name: &str) -> String {
    let name = name.trim().replace('"', "").to_lowercase();
    name.strip_prefix(DEFAULT_SCHEMA)
        .map_or_else(|| name.clone(), str::to_owned)
}

#[cfg(test)]
mod tests {
    use anyhow::Result;

    use super::{Grants, statements};

    const AUDIT: &str = "CREATE TABLE baukit_audit_entries (seq bigint, payload jsonb);
        CREATE TABLE baukit_audit_heads (tenant_id text);";
    const EVERY_TABLE: &str =
        "GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO shop_app;
        ALTER DEFAULT PRIVILEGES IN SCHEMA public
            GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO shop_app;";
    const REVOKES: &str = "REVOKE ALL ON _sqlx_migrations FROM shop_app;
        REVOKE UPDATE ON baukit_audit_entries FROM shop_app;
        GRANT UPDATE (payload) ON baukit_audit_entries TO shop_app;
        REVOKE DELETE ON baukit_audit_heads FROM shop_app;";

    fn messages(migrations: &[&str]) -> Result<Vec<String>> {
        let mut grants = Grants::default();
        for (number, text) in migrations.iter().enumerate() {
            for statement in statements(text) {
                grants.apply(&format!("{number}.sql"), &statement)?;
            }
        }
        Ok(grants
            .into_findings()
            .iter()
            .map(ToString::to_string)
            .collect())
    }

    fn assert_revokes(migrations: &[&str], expected: &[&str]) -> Result<()> {
        let messages = messages(migrations)?;
        assert_eq!(messages.len(), expected.len(), "{messages:?}");
        for (message, expected) in messages.iter().zip(expected) {
            assert!(message.contains(expected), "{message}");
        }
        Ok(())
    }

    #[test]
    fn a_grant_on_every_table_needs_the_revokes() -> Result<()> {
        assert_revokes(
            &[AUDIT, EVERY_TABLE],
            &[
                "`shop_app` gets INSERT, UPDATE, DELETE on `_sqlx_migrations`",
                "`shop_app` gets UPDATE on `baukit_audit_entries`",
                "`shop_app` gets DELETE on `baukit_audit_heads`",
            ],
        )?;
        assert_revokes(&[AUDIT, EVERY_TABLE, REVOKES], &[])
    }

    #[test]
    fn a_table_after_the_grants_needs_its_own_revoke() -> Result<()> {
        let consent = "CREATE TABLE IF NOT EXISTS public.consent_records (id uuid);";
        let messages = messages(&[AUDIT, EVERY_TABLE, REVOKES, consent])?;
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(messages[0].contains("3.sql"), "{messages:?}");
        assert!(messages[0].contains("`shop_app` gets UPDATE on `consent_records`"));
        assert_revokes(
            &[
                AUDIT,
                EVERY_TABLE,
                REVOKES,
                consent,
                "REVOKE UPDATE ON consent_records FROM shop_app;",
            ],
            &[],
        )
    }

    #[test]
    fn a_revoke_before_the_grant_does_not_count() -> Result<()> {
        assert_revokes(
            &[AUDIT, REVOKES, EVERY_TABLE],
            &[
                "_sqlx_migrations",
                "baukit_audit_entries",
                "baukit_audit_heads",
            ],
        )
    }

    #[test]
    fn each_role_needs_its_own_revoke() -> Result<()> {
        assert_revokes(
            &["GRANT ALL PRIVILEGES ON ALL TABLES IN SCHEMA public TO shop_app, \"shop_jobs\" WITH GRANT OPTION;
               REVOKE ALL ON TABLE _sqlx_migrations FROM shop_app CASCADE;"],
            &["`shop_jobs` gets INSERT, UPDATE, DELETE, TRUNCATE on `_sqlx_migrations`"],
        )
    }

    #[test]
    fn a_grant_inside_a_do_block_counts() -> Result<()> {
        assert_revokes(
            &["DO $$ BEGIN
                IF to_regrole('shop_app') IS NOT NULL THEN
                    GRANT SELECT, DELETE ON ALL TABLES IN SCHEMA public TO shop_app;
                END IF;
                EXECUTE 'GRANT INSERT ON ALL TABLES IN SCHEMA public TO shop_app';
            END $$;"],
            &["`shop_app` gets INSERT, DELETE on `_sqlx_migrations`"],
        )
    }

    #[test]
    fn grants_that_leave_the_guarded_rows_alone_pass() -> Result<()> {
        assert_revokes(
            &[
                AUDIT,
                "GRANT SELECT ON ALL TABLES IN SCHEMA public TO shop_reports;
                 GRANT SELECT, INSERT, DELETE, UPDATE (payload, seq) ON baukit_audit_entries TO shop_app;
                 GRANT SELECT, INSERT, UPDATE ON baukit_audit_heads, orders TO shop_app;
                 GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO shop_app;
                 GRANT EXECUTE ON FUNCTION prune(text) TO shop_app;
                 GRANT shop_reports TO shop_app;",
            ],
            &[],
        )
    }

    const ARCHIVE: &str = "CREATE TABLE baukit_audit_archive_chains (tenant_id text);
        CREATE TABLE baukit_audit_archive_segments (id uuid);
        CREATE TABLE baukit_audit_archive_objects (segment uuid);
        CREATE TABLE baukit_audit_archived_consents (tenant_id text);
        CREATE TABLE baukit_audit_archive_owners (store text);";
    const ARCHIVE_REVOKE: &str = "REVOKE INSERT, UPDATE, DELETE ON baukit_audit_archive_chains,
        baukit_audit_archive_segments, baukit_audit_archive_objects,
        baukit_audit_archived_consents, baukit_audit_archive_owners FROM shop_app;";

    #[test]
    fn a_grant_on_every_table_does_not_open_the_audit_archive() -> Result<()> {
        assert_revokes(
            &[
                EVERY_TABLE,
                "REVOKE ALL ON _sqlx_migrations FROM shop_app;",
                ARCHIVE,
            ],
            &[
                "`shop_app` gets INSERT, UPDATE, DELETE on `baukit_audit_archive_chains`",
                "`shop_app` gets INSERT, UPDATE, DELETE on `baukit_audit_archive_objects`",
                "`shop_app` gets INSERT, UPDATE, DELETE on `baukit_audit_archive_owners`",
                "`shop_app` gets INSERT, UPDATE, DELETE on `baukit_audit_archive_segments`",
                "`shop_app` gets INSERT, UPDATE, DELETE on `baukit_audit_archived_consents`",
            ],
        )?;
        assert_revokes(
            &[
                EVERY_TABLE,
                "REVOKE ALL ON _sqlx_migrations FROM shop_app;",
                ARCHIVE,
                ARCHIVE_REVOKE,
            ],
            &[],
        )
    }

    #[test]
    fn the_login_of_the_archive_job_gets_its_rights_by_name() -> Result<()> {
        assert_revokes(
            &[
                ARCHIVE,
                "GRANT SELECT, UPDATE ON baukit_audit_archive_chains TO archive_login;
                 GRANT SELECT, INSERT, UPDATE, DELETE ON baukit_audit_archive_segments,
                    baukit_audit_archive_objects, baukit_audit_archived_consents TO archive_login;
                 GRANT SELECT, INSERT, UPDATE ON baukit_audit_archive_owners TO archive_login;",
            ],
            &[],
        )?;
        assert_revokes(
            &[
                ARCHIVE,
                "GRANT ALL ON baukit_audit_archive_chains, baukit_audit_archive_owners TO archive_login;",
            ],
            &[
                "`archive_login` gets INSERT, DELETE, TRUNCATE on `baukit_audit_archive_chains`",
                "`archive_login` gets DELETE, TRUNCATE on `baukit_audit_archive_owners`",
            ],
        )
    }
}
