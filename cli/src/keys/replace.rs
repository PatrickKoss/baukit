use std::{fs, io::Write as _, path::Path};

use anyhow::{Context, Result, anyhow, bail, ensure};

use super::{
    document::{EncryptionRules, Plaintext, RootKeys, same_values},
    ports::{Encryption, History},
};
use crate::security_txt::CivilDate;

const LEFTOVER_MARK: &str = ".baukit-keys-";

pub(super) struct Replacement<'a> {
    pub(super) file: &'a Path,
    pub(super) new_key: &'a Plaintext,
    pub(super) today: CivilDate,
    pub(super) drop_previous: bool,
}

/// Makes `new_key` the current root key and the current one the previous.
///
/// The file changes in one rename at the end, so a crash leaves either version. As long as the current
/// key is not the one on the deployed branch, another run changes nothing.
pub(super) fn replace_root_key(
    request: &Replacement<'_>,
    encryption: &impl Encryption,
    history: &impl History,
) -> Result<Vec<String>> {
    let file = request.file;
    let shown = file.display();
    let ciphertext = fs::read_to_string(file).with_context(|| format!("could not read {shown}"))?;
    let Some(rules) = EncryptionRules::read(&ciphertext).with_context(|| format!("{shown}"))?
    else {
        bail!(
            "{shown} is not encrypted. Give it its first root key with `openssl rand -base64 32` and encrypt it with SOPS"
        );
    };
    let plaintext = encryption.decrypt(&ciphertext)?;
    let keys = RootKeys::find(plaintext.expose()).with_context(|| format!("{shown}"))?;
    ensure!(
        keys.current_is_a_root_key(),
        "`current` of Secret {} in {shown} is not 32 bytes of base64",
        keys.secret_name
    );
    if !is_deployed(file, &ciphertext, &keys, encryption, history)? {
        let base = history.base();
        return Ok(vec![
            format!("{shown} holds a root key that is not on {base}. Nothing changed."),
            format!(
                "Merge that change first. If it is merged, run `git fetch`, update your branch to {base} and run this again."
            ),
        ]);
    }
    if keys.holds_previous() && !request.drop_previous {
        bail!(
            "a new root key pushes the previous one out of {shown}. `baukit keys status` says when it may go. Then pass --drop-previous"
        );
    }

    let edited = keys.replaced(&plaintext, request.new_key, request.today)?;
    let encrypted = encryption.encrypt(&edited, &rules)?;
    ensure!(
        !encrypted.contains(request.new_key.expose()) && !encrypted.contains(keys.current.trim()),
        "SOPS left a root key readable; check which values the file encrypts. Nothing changed"
    );
    ensure!(
        EncryptionRules::read(&encrypted)?.as_ref() == Some(&rules),
        "SOPS used other recipients or rules than {shown} has; unset the SOPS_* variables that add keys. Nothing changed"
    );
    write_checked(file, &encrypted, |written| {
        let reopened = encryption.decrypt(written)?;
        ensure!(
            same_values(&reopened, &edited)?,
            "the new file does not decrypt to what baukit encrypted. {shown} did not change"
        );
        Ok(())
    })?;
    Ok(vec![
        format!(
            "{shown}: Secret {} has a new current root key, and the old one is now the previous.",
            keys.secret_name
        ),
        "Next: commit and merge the file, then check the rewrap as docs/runbooks/app/root-key.md of baukit says."
            .to_owned(),
    ])
}

fn is_deployed(
    file: &Path,
    ciphertext: &str,
    keys: &RootKeys,
    encryption: &impl Encryption,
    history: &impl History,
) -> Result<bool> {
    let Some(deployed) = history.base_version(file)? else {
        return Ok(false);
    };
    if deployed == ciphertext {
        return Ok(true);
    }
    if EncryptionRules::read(&deployed)?.is_none() {
        return Ok(false);
    }
    let base = history.base();
    let plaintext = encryption
        .decrypt(&deployed)
        .with_context(|| format!("could not open the version on {base}"))?;
    let deployed =
        RootKeys::find(plaintext.expose()).with_context(|| format!("the version on {base}"))?;
    Ok(deployed.current.trim() == keys.current.trim())
}

/// Replaces `file` in one step, after `check` accepted what was written beside it.
fn write_checked(
    file: &Path,
    contents: &str,
    check: impl FnOnce(&str) -> Result<()>,
) -> Result<()> {
    let (Some(directory), Some(name)) = (file.parent(), file.file_name()) else {
        bail!("{} names no file", file.display());
    };
    let prefix = format!(".{}{LEFTOVER_MARK}", name.to_string_lossy());
    remove_leftovers(directory, &prefix)?;
    let mut beside = tempfile::Builder::new()
        .prefix(&prefix)
        .tempfile_in(directory)
        .with_context(|| format!("could not write into {}", directory.display()))?;
    beside.write_all(contents.as_bytes())?;
    beside
        .as_file()
        .set_permissions(fs::metadata(file)?.permissions())?;
    beside.as_file().sync_all()?;
    check(&fs::read_to_string(beside.path())?)?;
    beside
        .persist(file)
        .map_err(|error| anyhow!(error.error))
        .with_context(|| format!("could not replace {}", file.display()))?;
    Ok(())
}

/// A run that was killed leaves its encrypted copy behind.
fn remove_leftovers(directory: &Path, prefix: &str) -> Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with(prefix) {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}
