//! `baukit keys`: replaces the root key in a product's SOPS file and reports on the keys there.

mod document;
mod git;
mod ports;
mod replace;
mod sops;
mod status;
#[cfg(test)]
mod tests;

use std::{fs, path::Path};

use anyhow::{Context, Result, anyhow};
use base64::{Engine as _, engine::general_purpose::STANDARD};

use crate::{cli::KeysCommand, security_txt::CivilDate};

use document::{Plaintext, ROOT_KEY_LENGTH};
use git::Git;
use replace::{Replacement, replace_root_key};
use sops::Sops;
use status::{StatusRequest, status};

/// Runs `baukit keys new` or `baukit keys status` and returns the lines to print.
///
/// # Errors
///
/// Fails when the file, git or SOPS cannot be read, or when the change would lose a root key. The
/// file then still holds its earlier contents.
pub fn run(command: &KeysCommand) -> Result<Vec<String>> {
    let (KeysCommand::New { file, base, .. } | KeysCommand::Status { file, base, .. }) = command;
    let file =
        fs::canonicalize(file).with_context(|| format!("could not find {}", file.display()))?;
    let directory = file.parent().unwrap_or_else(|| Path::new("/"));
    let history = Git::open(directory, base.as_deref())?;
    let today = CivilDate::today()?;
    match command {
        KeysCommand::New { drop_previous, .. } => {
            let replacement = Replacement {
                file: &file,
                new_key: &random_root_key()?,
                today,
                drop_previous: *drop_previous,
            };
            replace_root_key(&replacement, &Sops, &history)
        }
        KeysCommand::Status {
            backup_retention_days,
            ..
        } => {
            let request = StatusRequest {
                file: &file,
                today,
                backup_retention_days: *backup_retention_days,
            };
            status(&request, &history)
        }
    }
}

fn random_root_key() -> Result<Plaintext> {
    let mut key = [0; ROOT_KEY_LENGTH];
    getrandom::fill(&mut key)
        .map_err(|error| anyhow!("the system gave no random bytes: {error}"))?;
    Ok(Plaintext::new(STANDARD.encode(key)))
}
