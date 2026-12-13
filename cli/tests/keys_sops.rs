//! `baukit keys` on a git checkout with the pinned SOPS from `scripts/install-deploy-tools.sh` (the
//! `cli-policy-tests` gate step installs it). An ssh key stands in for the age identity.
#![cfg(test)]
use std::{
    env, fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use anyhow::{Context, Result, ensure};
use tempfile::TempDir;

const FIRST_KEY: &str = "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=";
const DATABASE_URL: &str = "postgres://app:hunter2@db/app";
const FILE: &str = "deploy/gitops/testing/runtime-secret.enc.yaml";
const REGEX: &str = "^(data|stringData)$";

/// Runs the real SOPS, logs each call with its arguments, and kills baukit before call `KILL_AT`.
const WRAPPER: &str = r#"#!/bin/sh
echo "$@" >>"$CALL_LOG"
if [ "$(wc -l <"$CALL_LOG")" -eq "${KILL_AT:-0}" ]; then
  kill -9 "$PPID"
  exit 1
fi
exec "$REAL_SOPS" "$@"
"#;

struct Checkout {
    directory: TempDir,
    sops: PathBuf,
}

fn pinned_sops() -> Result<PathBuf> {
    let tools = env::var_os("BAUKIT_TOOLS_DIR").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../.tools"),
        PathBuf::from,
    );
    let sops = tools.join("bin/sops");
    ensure!(
        sops.is_file(),
        "{} is missing; run scripts/install-deploy-tools.sh --only sops",
        sops.display()
    );
    Ok(fs::canonicalize(sops)?)
}

fn succeeded(output: &Output) -> Result<String> {
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

impl Checkout {
    /// A repository whose `origin/main` holds the encrypted file with one root key.
    fn new() -> Result<Self> {
        let checkout = Self {
            directory: tempfile::tempdir()?,
            sops: pinned_sops()?,
        };
        let root = checkout.directory.path();
        for directory in ["bin", "home", "repo/deploy/gitops/testing"] {
            fs::create_dir_all(root.join(directory))?;
        }
        let wrapper = root.join("bin/sops");
        fs::write(&wrapper, WRAPPER)?;
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755))?;
        let identity = root.join("identity");
        succeeded(
            &Command::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-C", "", "-f"])
                .arg(&identity)
                .output()?,
        )?;
        let recipient = fs::read_to_string(identity.with_extension("pub"))?;
        fs::write(
            checkout.file(),
            format!(
                "# runtime settings\napiVersion: v1\nkind: Secret\nmetadata:\n  name: app-runtime\nstringData:\n  APP__DATABASE__URL: {DATABASE_URL}\n---\n# root key\napiVersion: v1\nkind: Secret\nmetadata:\n  name: app-data-keys\ntype: Opaque\nstringData:\n  current: {FIRST_KEY}\n  previous: {FIRST_KEY}\n"
            ),
        )?;
        succeeded(
            &checkout
                .command(&checkout.sops)
                .args(["encrypt", "--in-place", "--encrypted-regex", REGEX, "--age"])
                .args([recipient.trim(), FILE])
                .output()?,
        )?;
        checkout.git(&["init", "--quiet", "--initial-branch", "main"])?;
        checkout.merge()?;
        Ok(checkout)
    }

    fn repository(&self) -> PathBuf {
        self.directory.path().join("repo")
    }

    fn file(&self) -> PathBuf {
        self.repository().join(FILE)
    }

    fn calls(&self) -> PathBuf {
        self.directory.path().join("calls")
    }

    fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let root = self.directory.path();
        let mut command = Command::new(program);
        command
            .current_dir(self.repository())
            .env("HOME", root.join("home"))
            .env("SOPS_AGE_SSH_PRIVATE_KEY_FILE", root.join("identity"))
            .env_remove("SOPS_AGE_KEY_FILE")
            .env_remove("SOPS_AGE_KEY");
        command
    }

    fn git(&self, arguments: &[&str]) -> Result<String> {
        succeeded(
            &self
                .command("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(arguments)
                .output()?,
        )
    }

    /// Commits the working tree and moves `origin/main` there.
    fn merge(&self) -> Result<()> {
        self.git(&["add", "."])?;
        self.git(&["commit", "--quiet", "--message", "change"])?;
        self.git(&["update-ref", "refs/remotes/origin/main", "HEAD"])?;
        Ok(())
    }

    fn keys(&self, arguments: &[&str], kill_at: usize) -> Result<Output> {
        let bin = self.directory.path().join("bin");
        let path = env::var_os("PATH").unwrap_or_default();
        fs::write(self.calls(), "")?;
        self.command(env!("CARGO_BIN_EXE_baukit"))
            .arg("keys")
            .args(arguments)
            .arg(FILE)
            .env(
                "PATH",
                env::join_paths([bin].into_iter().chain(env::split_paths(&path)))?,
            )
            .env("REAL_SOPS", &self.sops)
            .env("CALL_LOG", self.calls())
            .env("KILL_AT", kill_at.to_string())
            .output()
            .context("running baukit keys")
    }

    fn opened(&self) -> Result<String> {
        succeeded(&self.command(&self.sops).args(["decrypt", FILE]).output()?)
    }

    fn value(&self, key: &str) -> Result<String> {
        let opened = self.opened()?;
        let line = opened
            .lines()
            .find_map(|line| line.trim().strip_prefix(&format!("{key}: ")));
        line.map(str::to_owned).with_context(|| format!("no {key}"))
    }

    fn files_beside(&self) -> Result<usize> {
        let directory = self.file().parent().context("directory")?.to_path_buf();
        Ok(fs::read_dir(directory)?.count())
    }
}

#[test]
fn a_new_root_key_is_encrypted_for_the_same_recipients_and_shown_nowhere() -> Result<()> {
    let checkout = Checkout::new()?;
    let output = checkout.keys(&["new"], 0)?;
    let printed = succeeded(&output)? + &String::from_utf8_lossy(&output.stderr);
    let key = checkout.value("current")?;
    assert_ne!(key, FIRST_KEY);
    assert_eq!(checkout.value("previous")?, FIRST_KEY);
    assert_eq!(checkout.value("APP__DATABASE__URL")?, DATABASE_URL);

    let calls = fs::read_to_string(checkout.calls())?;
    assert_eq!(calls.lines().count(), 3, "{calls}");
    let on_disk = fs::read_to_string(checkout.file())?;
    for secret in [key.as_str(), FIRST_KEY, DATABASE_URL] {
        assert!(!printed.contains(secret), "printed a secret");
        assert!(!calls.contains(secret), "a secret is in an argument");
        assert!(
            !on_disk.contains(secret),
            "a secret is readable in the file"
        );
    }
    assert!(on_disk.contains("# root key"), "{on_disk}");
    Ok(())
}

#[test]
fn another_run_changes_nothing_until_the_merge() -> Result<()> {
    let checkout = Checkout::new()?;
    succeeded(&checkout.keys(&["new"], 0)?)?;
    let first = fs::read(checkout.file())?;
    assert!(succeeded(&checkout.keys(&["new"], 0)?)?.contains("Nothing changed"));
    checkout.git(&["checkout", "--quiet", "-b", "rotate"])?;
    checkout.git(&["commit", "--quiet", "--all", "--message", "rotate"])?;
    assert!(succeeded(&checkout.keys(&["new"], 0)?)?.contains("Nothing changed"));
    assert_eq!(fs::read(checkout.file())?, first);

    let second = checkout.value("current")?;
    checkout.git(&["update-ref", "refs/remotes/origin/main", "HEAD"])?;
    let refused = checkout.keys(&["new"], 0)?;
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--drop-previous"));
    succeeded(&checkout.keys(&["new", "--drop-previous"], 0)?)?;
    assert_eq!(checkout.value("previous")?, second);
    assert_ne!(checkout.value("current")?, second);
    Ok(())
}

#[test]
fn a_run_that_was_killed_leaves_the_old_file_and_the_next_one_finishes() -> Result<()> {
    const CALLS_OF_A_RUN: usize = 3;
    for kill_at in 1..=CALLS_OF_A_RUN {
        let checkout = Checkout::new()?;
        let before = fs::read(checkout.file())?;
        let killed = checkout.keys(&["new"], kill_at)?;
        assert_eq!(killed.status.code(), None, "call {kill_at} ends baukit");
        assert_eq!(fs::read(checkout.file())?, before, "call {kill_at}");
        let left = if kill_at == CALLS_OF_A_RUN { 2 } else { 1 };
        assert_eq!(checkout.files_beside()?, left, "call {kill_at}");

        succeeded(&checkout.keys(&["new"], 0)?)?;
        assert_eq!(checkout.value("previous")?, FIRST_KEY, "call {kill_at}");
        assert_ne!(checkout.value("current")?, FIRST_KEY, "call {kill_at}");
        assert_eq!(checkout.files_beside()?, 1, "call {kill_at}");
    }
    Ok(())
}

#[test]
fn status_needs_no_private_key_and_new_says_that_it_does() -> Result<()> {
    let checkout = Checkout::new()?;
    succeeded(&checkout.keys(&["new"], 0)?)?;
    checkout.merge()?;
    fs::remove_file(checkout.directory.path().join("identity"))?;
    let report = succeeded(&checkout.keys(&["status", "--backup-retention-days", "30"], 0)?)?;
    assert!(report.contains("Secret app-data-keys"), "{report}");
    assert!(report.contains("0 days ago"), "{report}");
    assert!(report.contains("on origin/main since"), "{report}");
    assert!(report.contains("It must stay until"), "{report}");
    assert_eq!(fs::read_to_string(checkout.calls())?, "");

    let before = fs::read(checkout.file())?;
    let refused = checkout.keys(&["new", "--drop-previous"], 0)?;
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("private age key"));
    assert_eq!(fs::read(checkout.file())?, before);
    Ok(())
}
