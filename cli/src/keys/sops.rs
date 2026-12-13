use std::{
    io::Write as _,
    process::{Command, Stdio},
};

use anyhow::{Context, Result, anyhow, bail};

use super::{
    document::{EncryptionRules, Plaintext},
    ports::Encryption,
};

const YAML_TO_YAML: [&str; 4] = ["--input-type", "yaml", "--output-type", "yaml"];

/// [`Encryption`] over the `sops` program. Contents go through pipes only, because arguments show up
/// in the process list and temporary files stay on the disk.
pub(super) struct Sops;

impl Encryption for Sops {
    fn decrypt(&self, ciphertext: &str) -> Result<Plaintext> {
        let mut command = Command::new("sops");
        command.arg("decrypt").args(YAML_TO_YAML);
        pipe(&mut command, ciphertext, "sops decrypt")
            .map(Plaintext::new)
            .context("the private age key of the environment must be available to SOPS, for example in SOPS_AGE_KEY_FILE")
    }

    fn encrypt(&self, plaintext: &Plaintext, rules: &EncryptionRules) -> Result<String> {
        let mut command = Command::new("sops");
        command
            .args(["--config", "/dev/null", "encrypt"])
            .args(YAML_TO_YAML)
            .args(["--filename-override", "secret.yaml", "--age"])
            .arg(rules.recipients.join(","));
        if let Some((name, value)) = &rules.selector {
            command
                .arg(format!("--{}", name.replace('_', "-")))
                .arg(value);
        }
        pipe(&mut command, plaintext.expose(), "sops encrypt")
    }
}

fn pipe(command: &mut Command, input: &str, name: &str) -> Result<String> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("running {name}; install SOPS"))?;
    let written = child
        .stdin
        .take()
        .ok_or_else(|| anyhow!("{name} has no standard input"))?
        .write_all(input.as_bytes());
    let output = child
        .wait_with_output()
        .with_context(|| format!("waiting for {name}"))?;
    if !output.status.success() {
        bail!(
            "{name} failed:\n{}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    written.with_context(|| format!("writing to {name}"))?;
    String::from_utf8(output.stdout).map_err(|_| anyhow!("{name} printed text that is not UTF-8"))
}
