use std::{
    collections::BTreeMap,
    ops::Range,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use bytes::Bytes;

use super::object::byte_count;
use crate::{ArchiveError, ArchiveKey, ArchivePart, ArchiveStore};

/// An in-memory [`ArchiveStore`] for tests, behind the `test-support` feature. Clones share the objects.
///
/// [`check_archive_store_conformance`](crate::check_archive_store_conformance) holds it equal to the
/// S3 adapter. [`Self::set_reachable`] and [`Self::overwrite`] cause the faults that a real store has.
#[derive(Clone, Debug, Default)]
pub struct MemoryArchiveStore {
    state: Arc<Mutex<State>>,
}

#[derive(Debug, Default)]
struct State {
    objects: BTreeMap<ArchiveKey, Bytes>,
    unreachable: bool,
}

#[derive(Debug, thiserror::Error)]
#[error("the in-memory archive is set to unreachable")]
struct Unreachable;

impl MemoryArchiveStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// While `false`, every call fails with [`ArchiveError::Unavailable`] and changes nothing.
    pub fn set_reachable(&self, reachable: bool) {
        self.lock().unreachable = !reachable;
    }

    /// Replaces the stored bytes behind the port's back, like a truncated or damaged object.
    pub fn overwrite(&self, key: &ArchiveKey, body: Bytes) {
        self.lock().objects.insert(key.clone(), body);
    }

    /// The keys of all objects, in order.
    #[must_use]
    pub fn keys(&self) -> Vec<ArchiveKey> {
        self.lock().objects.keys().cloned().collect()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn reachable(&self) -> Result<MutexGuard<'_, State>, ArchiveError> {
        let state = self.lock();
        if state.unreachable {
            return Err(ArchiveError::Unavailable(Box::new(Unreachable)));
        }
        Ok(state)
    }

    fn put_now(&self, key: &ArchiveKey, body: Bytes) -> Result<(), ArchiveError> {
        if body.is_empty() {
            return Err(ArchiveError::InvalidInput("archive body is empty"));
        }
        let mut state = self.reachable()?;
        if state.objects.contains_key(key) {
            return Err(ArchiveError::AlreadyExists);
        }
        state.objects.insert(key.clone(), body);
        Ok(())
    }

    fn read_now(&self, key: &ArchiveKey, range: &Range<u64>) -> Result<ArchivePart, ArchiveError> {
        if range.is_empty() {
            return Err(ArchiveError::InvalidInput("archive range is empty"));
        }
        let state = self.reachable()?;
        let object = state.objects.get(key).ok_or(ArchiveError::NotFound)?;
        let slice = usize::try_from(range.start)
            .ok()
            .zip(usize::try_from(range.end).ok())
            .and_then(|(start, end)| object.get(start..end))
            .ok_or(ArchiveError::OutOfRange)?;
        ArchivePart::new(range, byte_count(object), Bytes::copy_from_slice(slice))
    }
}

impl ArchiveStore for MemoryArchiveStore {
    async fn put(&self, key: &ArchiveKey, body: Bytes) -> Result<(), ArchiveError> {
        self.put_now(key, body)
    }

    async fn read_range(
        &self,
        key: &ArchiveKey,
        range: Range<u64>,
    ) -> Result<ArchivePart, ArchiveError> {
        self.read_now(key, &range)
    }

    async fn delete(&self, key: &ArchiveKey) -> Result<(), ArchiveError> {
        self.reachable()?.objects.remove(key);
        Ok(())
    }
}
