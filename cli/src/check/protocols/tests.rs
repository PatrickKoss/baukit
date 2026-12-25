use std::{collections::BTreeSet, fs, path::Path};

use anyhow::Result;

use super::{
    NAME, Protocols,
    sql::{self, Shape},
    writers,
};
use crate::check::{CheckConfig, CheckContext, CheckOptions, Rule, Severity};

const CRATE: &str = "backend/crates/shop/Cargo.toml";
const STORE: &str = "backend/crates/shop/src/store.rs";
const CLAIM: &str = r#"
    pub async fn claim(pool: &PgPool) {
        sqlx::query("UPDATE exports SET lease_until = $2 WHERE id = $1").execute(pool).await;
    }
"#;
const ENTRY: &str = r#"
[[protocol]]
name = "export-lease"
table = "exports"
model = "ExportLease"
test = "backend/tests/exports.rs#two_workers_export_once"
"#;

struct Repository(tempfile::TempDir);

impl Repository {
    fn new(files: &[(&str, &str)]) -> Result<Self> {
        let repository = Self(tempfile::tempdir()?);
        repository.write(CRATE, "[package]\nname = \"shop\"\n")?;
        for (path, text) in files {
            repository.write(path, text)?;
        }
        Ok(repository)
    }

    /// A product whose lease table `exports` is registered with an existing model and test.
    fn registered() -> Result<Self> {
        Self::new(&[
            (STORE, CLAIM),
            ("models/protocols.toml", ENTRY),
            (
                "models/ExportLease/ExportLease.tla",
                "---- MODULE ExportLease ----",
            ),
            (
                "backend/tests/exports.rs",
                "#[tokio::test]\n#[ignore = \"requires Docker\"]\nasync fn two_workers_export_once() {}\nfn helper() {}\n#[test]\n#[ignore]\nfn skipped() {}\n",
            ),
        ])
    }

    fn write(&self, path: &str, text: &str) -> Result<()> {
        let file = self.0.path().join(path);
        fs::create_dir_all(file.parent().unwrap_or(Path::new("")))?;
        Ok(fs::write(file, text)?)
    }

    fn run(&self, verbose: bool) -> Result<Vec<(Severity, String)>> {
        let config = CheckConfig::load(self.0.path())?;
        let context = CheckContext {
            root: self.0.path(),
            config: &config,
            options: CheckOptions {
                verbose,
                ..CheckOptions::default()
            },
        };
        Ok(Protocols
            .run(&context)?
            .into_iter()
            .map(|finding| (finding.severity, finding.to_string()))
            .collect())
    }

    fn errors(&self) -> Result<Vec<String>> {
        Ok(self
            .run(false)?
            .into_iter()
            .filter(|(severity, _)| *severity == Severity::Error)
            .map(|(_, text)| text)
            .collect())
    }

    /// The functions that write `table`, without their paths.
    fn writers(&self, table: &str) -> Result<BTreeSet<String>> {
        Ok(writers::find(self.0.path(), &[])?
            .remove(table)
            .unwrap_or_default()
            .into_iter()
            .map(|write| write.function.name)
            .collect())
    }
}

fn errors(files: &[(&str, &str)]) -> Result<Vec<String>> {
    Repository::new(files)?.errors()
}

fn shapes(sql: &str) -> Vec<(String, Vec<Shape>)> {
    sql::writes(sql, &[])
        .unwrap()
        .into_iter()
        .map(|write| (write.table, write.shapes.into_iter().collect()))
        .collect()
}

fn names(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn an_unregistered_lease_table_fails_and_names_every_writer_of_every_crate() -> Result<()> {
    let found = errors(&[
        (STORE, CLAIM),
        ("backend/crates/purge/Cargo.toml", "[package]"),
        (
            "backend/crates/purge/src/lib.rs",
            "async fn purge() { query(\"DELETE FROM exports WHERE id = $1\"); }",
        ),
    ])?;
    assert_eq!(found.len(), 1, "{found:?}");
    let message = &found[0];
    for part in [
        "protocols: backend/crates/shop/src/store.rs:3: proto-sql-lease: table `exports`:",
        "backend/crates/purge/src/lib.rs#purge, backend/crates/shop/src/store.rs#claim.",
        "models/protocols.toml",
    ] {
        assert!(message.contains(part), "{part} is not in {message}");
    }
    Ok(())
}

#[test]
fn a_tree_without_protocols_needs_no_register() -> Result<()> {
    let nothing: [&str; 0] = [];
    let calm = r#"
        /// Runs UPDATE exports SET lease_until = now().
        fn purge() {
            query("DELETE FROM logs WHERE id IN (SELECT id FROM logs FOR UPDATE SKIP LOCKED)");
            query("UPDATE reservations SET released_at = $1 WHERE id = $2");
            query("UPDATE notes SET body = $1, version = version + 1 WHERE id = $2 AND version = $3");
            query("UPDATE notes SET body = CASE WHEN lease_until = $1 THEN $2 END");
            query("INSERT INTO notes (id) VALUES ($1) ON CONFLICT (id) DO UPDATE SET body = EXCLUDED.body");
            query("SELECT id FROM exports WHERE lease_until < $1 FOR UPDATE");
        }
        #[cfg(test)]
        mod tests {
            fn seed() { query("UPDATE exports SET lease_until = now()"); }
        }
        #[tokio::test]
        async fn expires() { query("UPDATE exports SET lease_until = now()"); }
        #[cfg(test)]
        #[path = "store_checks.rs"]
        mod checks;
        #[cfg(test)]
        mod probes;
    "#;
    let seed = "fn seed() { query(\"UPDATE exports SET lease_until = now()\"); }";
    assert_eq!(
        errors(&[
            (STORE, calm),
            ("backend/crates/shop/src/store_checks.rs", seed),
            ("backend/crates/shop/src/store/probes.rs", seed),
            ("backend/crates/shop/src/probe_tests.rs", seed),
            ("backend/crates/shop/tests/store.rs", seed),
            ("templates/crates/__app__/src/lib.rs", seed),
        ])?,
        nothing
    );
    Ok(())
}

#[test]
fn lease_claim_and_monotonic_shapes() {
    use Shape::{Claim, Lease, Monotonic};
    let cases: [(&str, &str, &[Shape]); 16] = [
        ("UPDATE t SET locked_until = NULL", "t", &[Lease]),
        (
            "update only public.\"t\" as x set state = 1, x.refresh_lease = $1",
            "t",
            &[Lease],
        ),
        (
            "UPDATE billing.t SET (a, claimed_by) = ($1, $2)",
            "billing.t",
            &[Lease],
        ),
        (
            "INSERT INTO t (id, lease_id) VALUES ($1, $2) ON CONFLICT (id) DO UPDATE SET lease_id = EXCLUDED.lease_id",
            "t",
            &[Lease],
        ),
        ("INSERT INTO t (id, lease_id) VALUES ($1, $2)", "t", &[]),
        (
            "WITH d AS (SELECT id FROM t FOR UPDATE SKIP LOCKED) UPDATE t SET due_at = $1 FROM d WHERE d.id = t.id",
            "t",
            &[Claim],
        ),
        (
            "WITH c AS (UPDATE t SET attempts = attempts + 1 WHERE id IN (SELECT id FROM t FOR UPDATE SKIP LOCKED) RETURNING id) SELECT * FROM c",
            "t",
            &[Claim],
        ),
        ("UPDATE t SET due_at = $1", "t", &[]),
        (
            "INSERT INTO t VALUES ($1) ON CONFLICT (id) DO UPDATE SET revision = EXCLUDED.revision WHERE t.revision < EXCLUDED.revision",
            "t",
            &[Monotonic],
        ),
        (
            "INSERT INTO t VALUES ($1) ON CONFLICT (id) DO UPDATE SET rev = $2 WHERE $2::bigint > t.rev",
            "t",
            &[Monotonic],
        ),
        (
            "INSERT INTO t VALUES ($1) ON CONFLICT (id) DO UPDATE SET rev = $2 WHERE t.rev::bigint <= $2",
            "t",
            &[Monotonic],
        ),
        (
            "INSERT INTO t VALUES ($1) ON CONFLICT (id) DO UPDATE SET rev = $2 WHERE t.rev = $2",
            "t",
            &[],
        ),
        (
            "INSERT INTO t VALUES ($1) ON CONFLICT (id) DO UPDATE SET a = $2 WHERE t.updated_at < $2",
            "t",
            &[],
        ),
        ("DELETE FROM t WHERE lease_until = now()", "t", &[]),
        (
            "/* UPDATE x SET lease_id = 1 */ TRUNCATE TABLE t -- UPDATE y SET lease_id = 1",
            "t",
            &[],
        ),
        (
            "SELECT 'UPDATE x SET lease_id = 1'; MERGE INTO t USING s ON t.id = s.id WHEN MATCHED THEN UPDATE SET a = 1",
            "t",
            &[],
        ),
    ];
    for (sql, table, expected) in cases {
        assert_eq!(
            shapes(sql),
            [(table.to_owned(), expected.to_vec())],
            "{sql}"
        );
    }
    assert_eq!(shapes("UPDATE {table} SET lease_until = $1"), []);
    assert_eq!(shapes("CREATE TRIGGER x BEFORE UPDATE ON t"), []);
}

#[test]
fn every_form_of_sql_in_rust_is_read() -> Result<()> {
    let repository = Repository::new(&[
        (
            STORE,
            r##"
            use crate::sql::SHARED;
            const OWN: &str = "UPDATE t SET a = 1";
            const TABLE: &str = "t";
            const UNUSED: &str = "UPDATE t SET a = 1";
            macro_rules! assignments { () => { "a = NULL" }; }
            fn plain() { query("UPDATE t \
                                SET a = 1"); }
            fn raw() { query(r#"UPDATE "t"
                SET a = 1"#); }
            fn joined() { query(concat!("UPDATE ", "t SET ", assignments!())); }
            fn nested() { query(concat!(concat!("DELETE", " FROM "), "t")); }
            fn added() { sqlx::query!("UPDATE t " + "SET a = $1", 1); }
            fn typed() { sqlx::query_as!(Row, "UPDATE t SET a = $1 RETURNING id", 1); }
            fn constant() { query(OWN); }
            fn shared() { query(SHARED); }
            fn named() { query(format!("DELETE FROM {TABLE}")); }
            fn positional() { query(format!("DELETE FROM {} WHERE id = $1", TABLE)); }
            fn included() { query(include_str!("purge.sql")); }
            fn file() { sqlx::query_file!("queries/purge.sql", 1); }
            fn migration() { query(include_str!("../migrations/0001.sql")); }
            fn local() { const INNER: &str = "DELETE FROM t"; query(INNER); }
            impl Store { fn method() { let run = async move { query("DELETE FROM t") }; } }
            fn reads() { query("SELECT * FROM t"); }
        "##,
        ),
        (
            "backend/crates/shop/src/sql.rs",
            "const PREFIX: &str = \"UPDATE t\"; pub const SHARED: &str = concat!(PREFIX, \" SET a = 1\");",
        ),
        ("backend/crates/shop/src/purge.sql", "DELETE FROM t"),
        ("backend/crates/shop/queries/purge.sql", "DELETE FROM t"),
        ("backend/crates/shop/migrations/0001.sql", "DELETE FROM t"),
    ])?;
    assert_eq!(
        repository.writers("t")?,
        names(&[
            "UNUSED",
            "added",
            "constant",
            "file",
            "included",
            "joined",
            "local",
            "method",
            "named",
            "nested",
            "plain",
            "positional",
            "raw",
            "shared",
            "typed",
        ])
    );
    Ok(())
}

#[test]
fn a_file_that_is_not_rust_is_an_error_when_it_holds_sql() -> Result<()> {
    let repository = Repository::new(&[(STORE, "fn a() { \"UPDATE t SET a = 1\" ")])?;
    let error = format!("{:#}", repository.errors().unwrap_err());
    assert!(error.contains("store.rs as Rust"), "{error}");
    Ok(())
}

#[test]
fn an_exclude_does_not_hide_a_writer() -> Result<()> {
    let repository = Repository::new(&[
        (STORE, CLAIM),
        (
            "backend/crates/shop/src/old.rs",
            "fn expire() { query(\"UPDATE exports SET lease_until = NULL\"); }",
        ),
        (
            "baukit-check.toml",
            "[protocols]\nexclude = [{ paths = \"**/old.rs\", reason = \"goes away\" }]\n",
        ),
    ])?;
    let found = repository.errors()?;
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("store.rs:3:"), "{found:?}");
    assert!(found[0].contains("old.rs#expire"), "{found:?}");
    Ok(())
}

#[test]
fn a_waiver_names_the_table_and_lease_columns_extend_the_names() -> Result<()> {
    let store = "fn hold() { query(\"UPDATE seats SET held_until = $1\"); }";
    let settings = "[protocols]\nlease-columns = [\"held_until\"]\n";
    assert!(errors(&[(STORE, store)])?.is_empty());
    let found = errors(&[(STORE, store), ("baukit-check.toml", settings)])?;
    assert!(found[0].contains("table `seats`"), "{found:?}");
    let waived = format!(
        "{settings}[[protocols.waivers]]\nrule = \"proto-sql-lease\"\ntable = \"seats\"\nreason = \"one worker\"\n"
    );
    assert!(errors(&[(STORE, store), ("baukit-check.toml", &waived)])?.is_empty());
    Ok(())
}

#[test]
fn a_registered_table_passes_and_verbose_lists_its_writers() -> Result<()> {
    let repository = Repository::registered()?;
    assert_eq!(repository.errors()?, Vec::<String>::new());
    assert_eq!(
        repository.run(true)?,
        [(
            Severity::Note,
            format!("{NAME}: models/protocols.toml: note: protocol `export-lease`: {STORE}#claim")
        )]
    );
    Ok(())
}

#[test]
fn the_register_accepts_the_code_hash_and_a_baukit_model() -> Result<()> {
    let repository = Repository::registered()?;
    let entry = ENTRY.replace(
        "\"ExportLease\"",
        "\"baukit:JobLease\"\ncode = \"sha256:00\"",
    );
    repository.write("models/protocols.toml", &entry)?;
    assert_eq!(repository.errors()?, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_lease_table_uses_the_model_that_baukit_ships() -> Result<()> {
    let found = errors(&[(STORE, CLAIM)])?;
    assert!(found[0].contains("`model = \"baukit:Lease\"`"), "{found:?}");

    let repository = Repository::registered()?;
    let entry = ENTRY.replace("ExportLease", "baukit:Lease");
    repository.write("models/protocols.toml", &entry)?;
    fs::remove_dir_all(repository.0.path().join("models/ExportLease"))?;
    assert_eq!(repository.errors()?, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_wrong_entry_fails_and_says_what_is_wrong() -> Result<()> {
    let test = "test = \"backend/tests/exports.rs#two_workers_export_once\"";
    let model = "model = \"ExportLease\"";
    let table = "table = \"exports\"";
    let function = format!("functions = [\"{STORE}#gone\"]");
    let twice = format!("functions = [\"{STORE}#claim\", \"{STORE}#claim\"]");
    let cases = [
        (
            table,
            "table = \"gone\"",
            "no production function writes the table `gone`",
        ),
        (table, "table = \"exp*\"", "is not the name of one table"),
        (table, "", "names neither a table nor functions"),
        (
            table,
            "functions = [\"backend/crates/**\"]",
            "does not name one function",
        ),
        (
            table,
            "functions = [\"backend/crates#claim\"]",
            "does not exist",
        ),
        (table, &function, "has no function `gone`"),
        (table, &twice, "is already in the entry `export-lease`"),
        (
            model,
            "model = \"Exports\"",
            "expected models/Exports/Exports.tla",
        ),
        (
            model,
            "model = \"baukit:Exports\"",
            "baukit has no model `Exports`",
        ),
        (model, "", "needs either a `model` or a `tool`"),
        (model, "tool = \"proptest\"", "has no `reason`"),
        (
            model,
            "tool = \"proptest\"\nreason = \"x\"",
            "does not use `proptest`",
        ),
        (
            model,
            "tool = \"hope\"\nreason = \"x\"",
            "`hope` is no known tool",
        ),
        (test, "", "has no `test`"),
        (
            test,
            "test = \"backend/tests/exports.rs\"",
            "needs the form `path#name`",
        ),
        (
            test,
            "test = \"backend/tests/gone.rs#a\"",
            "`backend/tests/gone.rs` does not exist",
        ),
        (
            test,
            "test = \"backend/tests/exports.rs#gone\"",
            "has no test `gone`",
        ),
        (
            test,
            "test = \"backend/tests/exports.rs#helper\"",
            "is not a test",
        ),
        (
            test,
            "test = \"backend/tests/exports.rs#skipped\"",
            "is ignored without a reason",
        ),
    ];
    for (line, replacement, expected) in cases {
        let repository = Repository::registered()?;
        repository.write("models/protocols.toml", &ENTRY.replace(line, replacement))?;
        let found = repository.errors()?;
        assert!(
            found.iter().any(|message| message
                .contains("models/protocols.toml: proto-register: protocol `export-lease`: ")
                && message.contains(expected)),
            "{replacement}: {found:?}"
        );
    }
    Ok(())
}

#[test]
fn two_entries_for_one_table_fail() -> Result<()> {
    let repository = Repository::registered()?;
    let second = ENTRY.replace("export-lease", "exports");
    repository.write("models/protocols.toml", &format!("{ENTRY}{second}"))?;
    let found = repository.errors()?;
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].contains("the table `exports` is already in the entry `export-lease`"),
        "{found:?}"
    );
    Ok(())
}

#[test]
fn a_product_may_not_lease_the_rows_of_a_baukit_table() -> Result<()> {
    let store = r#"
        fn requeue() { query("UPDATE job_outbox SET locked_until = NULL"); }
        fn purge() { query("DELETE FROM job_outbox"); }
    "#;
    let repository = Repository::new(&[(STORE, store), ("baukit.toml", "")])?;
    let found = repository.errors()?;
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].contains(&format!(
            "proto-sql-foreign-lease: function `{STORE}#requeue`"
        )),
        "{found:?}"
    );
    repository.write("backend/tests/jobs.rs", "#[test]\nfn requeues() {}\n")?;
    repository.write(
        "models/protocols.toml",
        &format!(
            "[[protocol]]\nname = \"requeue\"\nfunctions = [\"{STORE}#requeue\"]\nmodel = \"baukit:JobLease\"\ntest = \"backend/tests/jobs.rs#requeues\"\n"
        ),
    )?;
    assert_eq!(repository.errors()?, Vec::<String>::new());
    Ok(())
}

/// The findings and notes about `max-without-model` for a register with two entries that have no
/// model and one that has a model of baukit, with `settings` under `[protocols]`.
fn limit_findings(settings: &str) -> Result<Vec<(Severity, String)>> {
    let entry = |name: &str, guard: &str| {
        format!(
            "[[protocol]]\nname = \"{name}\"\nfunctions = [\"web/src/turns.ts#{name}\"]\n{guard}\ntest = \"web/src/orders.test.ts#agrees\"\n"
        )
    };
    let tool = "tool = \"fast-check\"\nreason = \"no model has the tabs\"";
    let register = [
        entry("take", tool),
        entry("give", tool),
        entry("lease", "model = \"baukit:JobLease\""),
    ]
    .concat();
    let repository = Repository::new(&[
        ("models/protocols.toml", &register),
        (
            "web/src/turns.ts",
            "function take() {}\nfunction give() {}\nfunction lease() {}\n",
        ),
        (
            "web/src/orders.test.ts",
            "import fc from \"fast-check\";\nit(\"agrees\", () => {});\n",
        ),
        ("baukit-check.toml", &format!("[protocols]\n{settings}")),
    ])?;
    repository.run(false)
}

#[test]
fn entries_without_a_model_stay_within_the_limit() -> Result<()> {
    let over = "protocols: models/protocols.toml: entries without a `model`: 2, at most 0 are allowed by `[protocols] max-without-model`: take, give; add a model, or raise the limit with a `max-without-model-reason`";
    for unset in ["", "max-without-model = 0\n"] {
        assert_eq!(limit_findings(unset)?, [(Severity::Error, over.to_owned())]);
    }

    let raised = "max-without-model = 2\nmax-without-model-reason = \"Two locks between tabs.\"\n";
    assert_eq!(
        limit_findings(raised)?,
        [(
            Severity::Note,
            "protocols: baukit-check.toml: note: `[protocols] max-without-model = 2` (default 0): Two locks between tabs.".to_owned()
        )]
    );
    Ok(())
}

#[test]
fn a_raised_limit_needs_a_reason_and_no_more_than_the_entries() -> Result<()> {
    let cases = [
        (
            "max-without-model = 2",
            "`[protocols] max-without-model = 2` raises the default of 0 without a `max-without-model-reason`",
        ),
        (
            "max-without-model = 2\nmax-without-model-reason = \" \"",
            "raises the default of 0 without a `max-without-model-reason`",
        ),
        (
            "max-without-model = 3\nmax-without-model-reason = \"Locks.\"",
            "`[protocols] max-without-model = 3` is higher than needed; lower it to 2",
        ),
        (
            "max-without-model = 1\nmax-without-model-reason = \"Locks.\"",
            "entries without a `model`: 2, at most 1 are allowed",
        ),
    ];
    for (settings, expected) in cases {
        let errors: Vec<String> = limit_findings(settings)?
            .into_iter()
            .filter(|(severity, _)| *severity == Severity::Error)
            .map(|(_, text)| text)
            .collect();
        assert_eq!(errors.len(), 1, "{settings}: {errors:?}");
        assert!(errors[0].contains(expected), "{settings}: {errors:?}");
    }

    let unneeded = limit_findings("max-without-model-reason = \"Locks.\"")?;
    assert!(
        unneeded
            .iter()
            .any(|(severity, text)| *severity == Severity::Error
                && text.contains("max-without-model-reason` explains no raise")),
        "{unneeded:?}"
    );
    Ok(())
}

#[test]
fn the_limit_follows_the_level_of_the_register_rule() -> Result<()> {
    let report = limit_findings("level = \"report\"\nlevel-reason = \"First run.\"\n")?;
    assert_eq!(report.len(), 1);
    assert_eq!(report[0].0, Severity::Note);

    let off = "[protocols.rules]\nproto-register = { level = \"off\", reason = \"Later.\" }\n";
    assert_eq!(limit_findings(off)?, []);
    Ok(())
}

#[test]
fn no_waiver_accepts_an_entry_over_the_limit() -> Result<()> {
    let waiver = "[[protocols.waivers]]\nrule = \"proto-register\"\nprotocol = \"take\"\nreason = \"Later.\"\n";
    let found = limit_findings(waiver)?;
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found[0].1.contains("matches no finding"), "{found:?}");
    assert!(found[1].1.contains("at most 0 are allowed"), "{found:?}");
    Ok(())
}

#[test]
fn browser_locks_and_channels_are_found_by_function() -> Result<()> {
    let source = "export class Turns {\n  async #take() { await navigator.locks.request('turn', run); }\n}\nconst open = () => new BroadcastChannel('turns');\nconst early = new BroadcastChannel('early');\n";
    let repository = Repository::new(&[
        ("web/src/turns.ts", source),
        ("web/src/turns.test.ts", source),
    ])?;
    let found = repository.errors()?;
    assert_eq!(found.len(), 3, "{found:?}");
    for part in [
        "web/src/turns.ts:2: proto-ts-weblock: function `web/src/turns.ts#take`",
        "web/src/turns.ts:4: proto-ts-broadcast: function `web/src/turns.ts#open`",
        "web/src/turns.ts:5: proto-ts-broadcast: function `web/src/turns.ts#module`",
    ] {
        assert!(
            found.iter().any(|message| message.contains(part)),
            "{part}: {found:?}"
        );
    }
    repository.write(
        "web/src/orders.test.ts",
        "import fc from 'fast-check';\nit('agrees', run);\n",
    )?;
    repository.write(
        "models/protocols.toml",
        "[[protocol]]\nname = \"turns\"\nfunctions = [\"web/src/turns.ts#take\", \"web/src/turns.ts#open\", \"web/src/turns.ts#module\"]\ntool = \"fast-check\"\nreason = \"no model has the tabs\"\ntest = \"web/src/orders.test.ts#agrees\"\n",
    )?;
    repository.write(
        "baukit-check.toml",
        "[protocols]\nmax-without-model = 1\nmax-without-model-reason = \"No model has the tabs.\"\n",
    )?;
    assert_eq!(repository.errors()?, Vec::<String>::new());
    Ok(())
}

#[test]
fn the_job_table_of_this_repository_lists_writers_of_every_crate() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let functions: BTreeSet<String> = writers::find(&root, &[])?
        .remove("job_outbox")
        .unwrap_or_default()
        .into_iter()
        .map(|write| write.function.to_string())
        .collect();
    for expected in [
        "baukit-jobs/src/store/enqueue.rs#enqueue_on",
        "baukit-jobs/src/store.rs#cleanup_terminal_jobs",
        "baukit-jobs/src/store/lease.rs#release_on",
        "baukit-jobs/src/store/lease.rs#heartbeat_on",
        "baukit-data-subject/src/server/store.rs#purge_operations",
        "baukit-erasure/src/postgres/mod.rs#release_job",
        "baukit-suite/src/adapters/postgres/lease.rs#withhold",
    ] {
        assert!(
            functions.contains(&format!("rust/crates/{expected}")),
            "{expected} is not in {functions:?}"
        );
    }
    Ok(())
}
