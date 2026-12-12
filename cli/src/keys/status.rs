use std::{fs, path::Path};

use anyhow::{Context, Result, bail};

use super::{
    document::{EncryptionRules, RootKeys},
    ports::History,
};
use crate::security_txt::CivilDate;

const MAX_AGE_DAYS: i64 = 365;
/// Flux applies the change and every data key is rewrapped well within this time after the merge.
/// Backups made until then still need the old root key.
const REWRAP_DAYS: i64 = 1;

pub(super) struct StatusRequest<'a> {
    pub(super) file: &'a Path,
    pub(super) today: CivilDate,
    pub(super) backup_retention_days: Option<u32>,
}

/// Reports on the root keys from what SOPS leaves readable, so it needs no private key.
pub(super) fn status(request: &StatusRequest<'_>, history: &impl History) -> Result<Vec<String>> {
    let shown = request.file.display();
    let text =
        fs::read_to_string(request.file).with_context(|| format!("could not read {shown}"))?;
    if EncryptionRules::read(&text)
        .with_context(|| format!("{shown}"))?
        .is_none()
    {
        bail!("{shown} is not encrypted");
    }
    let keys = RootKeys::find(&text).with_context(|| format!("{shown}"))?;
    let merged = merged_on(request.file, &keys, history)?;
    let base = history.base();
    let mut lines = vec![format!("{shown}: Secret {}", keys.secret_name)];
    lines.push(match merged {
        Some(date) => format!("current: in this form on {base} since {date} (git)"),
        None => format!("current: not on {base} yet"),
    });
    lines.push(current_age(&keys, merged, request.today));
    lines.push(previous_key(&keys, merged, request, base));
    Ok(lines)
}

/// The encrypted text of a value is different each time SOPS encrypts it, so it identifies the change.
fn merged_on(file: &Path, keys: &RootKeys, history: &impl History) -> Result<Option<CivilDate>> {
    let Some(deployed) = history.base_version(file)? else {
        return Ok(None);
    };
    if !deployed.contains(&keys.current) {
        return Ok(None);
    }
    history.on_base_since(file, &keys.current)
}

fn current_age(keys: &RootKeys, merged: Option<CivilDate>, today: CivilDate) -> String {
    let created = keys.current_created.as_deref().and_then(CivilDate::parse);
    let (text, since) = match (created, merged) {
        (Some(date), _) => (
            format!(
                "created {date}, {} days ago (written by `baukit keys new`)",
                date.days_until(today)
            ),
            date,
        ),
        (None, Some(date)) => (
            format!(
                "no creation date, because `baukit keys new` did not make it; at least {} days old",
                date.days_until(today)
            ),
            date,
        ),
        (None, None) => {
            return "current: no creation date, because `baukit keys new` did not make it"
                .to_owned();
        }
    };
    if since.days_until(today) > MAX_AGE_DAYS {
        format!("current: {text}. Replace it: a root key lives at most {MAX_AGE_DAYS} days")
    } else {
        format!("current: {text}")
    }
}

fn previous_key(
    keys: &RootKeys,
    merged: Option<CivilDate>,
    request: &StatusRequest<'_>,
    base: &str,
) -> String {
    let Some(created) = &keys.previous_created else {
        return "previous: not set by `baukit keys new`; the same value as the current one unless someone changed it by hand".to_owned();
    };
    let key = format!("previous: created {created}");
    let Some(merged) = merged else {
        return format!(
            "{key}. It must stay: the services still use it until the change is on {base}"
        );
    };
    let last_backup = merged.add_days(REWRAP_DAYS);
    let Some(retention) = request.backup_retention_days else {
        return format!(
            "{key}. It must stay until every database backup up to {last_backup} has expired; pass --backup-retention-days for the date"
        );
    };
    let free = last_backup.add_days(i64::from(retention));
    if request.today.days_until(free) > 0 {
        format!("{key}. It must stay until {free}: backups up to {last_backup} need it")
    } else {
        format!(
            "{key}. It may go: backups up to {last_backup} expired by {free}. First check that `data_key_unopenable_keys` is zero and the data keys were rewrapped"
        )
    }
}
