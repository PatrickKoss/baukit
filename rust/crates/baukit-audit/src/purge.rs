use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use baukit_core::maintenance::{PurgeBatch, Purges};
use jiff::Timestamp;

use crate::{AuditError, AuditLog, ChainVerification, RetentionPolicy, pass::Pass};

/// The purge of `baukit_audit_entries` for the maintenance run.
///
/// It verifies the chains of every tenant and then applies `policy`, so retention never removes rows
/// before a break in them is counted. Tenants with a broken chain are its
/// [`findings`](PurgeBatch::findings), and retention goes on. A batch verifies one tenant or
/// retains one bounded part of one chain, so a cancelled run stops between tenants. Use it instead of
/// [`AuditMaintenanceJob`](crate::AuditMaintenanceJob), not next to it.
#[must_use]
pub fn purges<L: AuditLog + 'static>(log: L, policy: RetentionPolicy) -> Purges {
    let verification = Arc::new(ChainVerification::new(log));
    let passes = Arc::new(Passes::default());
    Purges::new().with("baukit_audit_entries", move |now| {
        let verification = Arc::clone(&verification);
        let passes = Arc::clone(&passes);
        async move {
            let mut pass = passes.take(now);
            let step = pass.step(&verification, &policy, now).await?;
            if step.more {
                passes.put_back(now, pass);
            }
            Ok::<_, AuditError>(PurgeBatch {
                deleted: step.deleted,
                more: step.more,
                findings: step.broken,
            })
        }
    })
}

/// The unfinished pass of each maintenance run, by the time of the run.
///
/// A batch takes its pass out, so a failed or dropped batch leaves nothing behind. A cancelled run
/// leaves its pass, and the next run drops it.
#[derive(Debug, Default)]
struct Passes(Mutex<BTreeMap<Timestamp, Pass>>);

impl Passes {
    fn take(&self, now: Timestamp) -> Pass {
        let mut passes = self.lock();
        passes.remove(&now).unwrap_or_else(|| {
            *passes = passes.split_off(&now);
            Pass::default()
        })
    }

    fn put_back(&self, now: Timestamp, pass: Pass) {
        self.lock().insert(now, pass);
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<Timestamp, Pass>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
