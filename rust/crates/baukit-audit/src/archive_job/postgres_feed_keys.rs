//! The sealed key of each activity feed, in `baukit_activity_feed_keys`.

use std::collections::BTreeMap;

use baukit_credential_vault::{
    CredentialCipher, CredentialSecrets, CredentialVaultError, EncryptedField, RecordKey,
    SealedCredentials,
    managed::{
        KeyRingStore, ManagedKeyError, ManagedKeys, PostgresKeyRingStep, ResealBatch, RingKeys,
        RowWriteError, SealedRows,
    },
};
use sqlx::PgPool;
use uuid::Uuid;

use super::AuditArchiveError;
use crate::AuditError;

const KEY_FIELD: &str = "key";
const FOREIGN_KEY: &str = "baukit_activity_feed_keys_data_key";
/// A rotation can seal the rows again between the read of a row and the read of its data key.
const LOAD_ATTEMPTS: usize = 2;

type KeyColumns = (Uuid, Uuid, String, i32, Vec<u8>, Vec<u8>);

fn seal_new(cipher: &CredentialCipher, feed: Uuid) -> Result<NewKey, CredentialVaultError> {
    let secrets =
        CredentialSecrets::new().with(KEY_FIELD, RecordKey::generate()?.as_bytes().to_vec())?;
    NewKey::of(cipher.seal_record_for(feed, feed, &secrets)?)
        .ok_or(CredentialVaultError::InvalidConfiguration)
}

fn open(cipher: &CredentialCipher, row: KeyColumns) -> Result<RecordKey, CredentialVaultError> {
    let (feed, sealed) = record(row);
    let opened = cipher.open_record_for(feed, &sealed)?;
    RecordKey::from_bytes(opened.get(KEY_FIELD).unwrap_or_default())
}

fn record(
    (feed, record_id, _, key_version, nonce, ciphertext): KeyColumns,
) -> (Uuid, SealedCredentials) {
    let field = EncryptedField { ciphertext, nonce };
    let sealed = SealedCredentials {
        scope_id: feed,
        record_id,
        fields: [(KEY_FIELD.to_owned(), field)].into(),
        key_version,
    };
    (feed, sealed)
}

struct NewKey {
    feed: Uuid,
    record_id: Uuid,
    key_version: i32,
    field: EncryptedField,
}

impl NewKey {
    fn of(mut sealed: SealedCredentials) -> Option<Self> {
        Some(Self {
            feed: sealed.scope_id,
            record_id: sealed.record_id,
            key_version: sealed.key_version,
            field: sealed.fields.remove(KEY_FIELD)?,
        })
    }
}

/// The keys of some feeds. A feed that is in neither map has none.
#[derive(Default)]
pub(super) struct OpenedKeys {
    pub(super) keys: BTreeMap<Uuid, RecordKey>,
    /// Feeds whose stored key does not open.
    pub(super) unopened: BTreeMap<Uuid, AuditArchiveError>,
}

impl OpenedKeys {
    fn knows(&self, feed: &Uuid) -> bool {
        self.keys.contains_key(feed) || self.unopened.contains_key(feed)
    }
}

/// Makes and opens the keys of feeds.
#[derive(Clone)]
pub(super) struct FeedKeys<K> {
    pool: PgPool,
    ring: ManagedKeys<K>,
}

impl<K: KeyRingStore + 'static> FeedKeys<K> {
    pub(super) const fn new(pool: PgPool, ring: ManagedKeys<K>) -> Self {
        Self { pool, ring }
    }

    /// The keys of `feeds`, made where a feed has none. A feed that an erasure deleted is left out.
    pub(super) async fn load_or_create(
        &self,
        feeds: &[Uuid],
    ) -> Result<OpenedKeys, AuditArchiveError> {
        let known = self.load(feeds).await?;
        let missing: Vec<Uuid> = feeds
            .iter()
            .filter(|feed| !known.knows(feed))
            .copied()
            .collect();
        if missing.is_empty() {
            return Ok(known);
        }
        self.create(&missing).await?;
        self.load(feeds).await
    }

    /// The stored keys of `feeds`.
    ///
    /// # Errors
    ///
    /// When the database or the ring fails. A key that does not open is no error.
    pub(super) async fn load(&self, feeds: &[Uuid]) -> Result<OpenedKeys, AuditArchiveError> {
        let mut opened = OpenedKeys::default();
        let mut gone = feeds.to_vec();
        for _ in 0..LOAD_ATTEMPTS {
            gone = self.load_into(&mut opened, &gone).await?;
            if gone.is_empty() {
                break;
            }
        }
        Ok(opened)
    }

    /// Returns the feeds whose data key a rotation deleted after their rows were read. They count as unopened
    /// until a later call opens them.
    async fn load_into(
        &self,
        opened: &mut OpenedKeys,
        feeds: &[Uuid],
    ) -> Result<Vec<Uuid>, AuditArchiveError> {
        let rows: Vec<KeyColumns> = sqlx::query_as(
            "SELECT feed, record_id, ring, key_version, nonce, ciphertext \
             FROM baukit_activity_feed_keys WHERE feed = ANY ($1)",
        )
        .bind(feeds)
        .fetch_all(&self.pool)
        .await?;
        let mut gone = Vec::new();
        for row in rows {
            let feed = row.0;
            match self.open_row(row).await? {
                Ok(key) => {
                    opened.unopened.remove(&feed);
                    opened.keys.insert(feed, key);
                }
                Err(error) => {
                    if matches!(
                        error,
                        AuditArchiveError::Keys(ManagedKeyError::MissingKey { .. })
                    ) {
                        gone.push(feed);
                    }
                    opened.unopened.insert(feed, error);
                }
            }
        }
        Ok(gone)
    }

    /// The inner error concerns this row only.
    async fn open_row(
        &self,
        row: KeyColumns,
    ) -> Result<Result<RecordKey, AuditArchiveError>, AuditArchiveError> {
        let (_, _, ring, version, ..) = &row;
        if ring != self.ring.ring().as_str() {
            let error = AuditError::Corrupt("another ring seals the key of a feed");
            return Ok(Err(error.into()));
        }
        let version = *version;
        let keys = match self.ring.keys_for(version).await {
            Ok(Some(keys)) => keys,
            Ok(None) => {
                let ring = self.ring.ring().to_string();
                return Ok(Err(ManagedKeyError::MissingKey { ring, version }.into()));
            }
            Err(error @ ManagedKeyError::UnopenableKey { .. }) => return Ok(Err(error.into())),
            Err(error) => return Err(error.into()),
        };
        Ok(open(keys.cipher(), row).map_err(|error| ManagedKeyError::from(error).into()))
    }

    /// Stores a key for every feed that still exists and has none. It never replaces a key, and an erasure
    /// that commits first leaves no feed to store one for.
    async fn create(&self, feeds: &[Uuid]) -> Result<(), AuditArchiveError> {
        self.ring
            .store_row(async |ring| {
                let new: Result<Vec<NewKey>, _> = feeds
                    .iter()
                    .map(|feed| seal_new(ring.cipher(), *feed))
                    .collect();
                match new {
                    Ok(new) => self.insert(&new).await.map(Ok),
                    Err(error) => Ok(Err(error)),
                }
            })
            .await?
            .map_err(ManagedKeyError::from)?;
        Ok(())
    }

    async fn insert(&self, new: &[NewKey]) -> Result<(), RowWriteError> {
        let column = |of: fn(&NewKey) -> Uuid| -> Vec<Uuid> { new.iter().map(of).collect() };
        let bytes = |of: fn(&NewKey) -> &[u8]| -> Vec<&[u8]> { new.iter().map(of).collect() };
        sqlx::query(
            "INSERT INTO baukit_activity_feed_keys \
               (feed, record_id, ring, key_version, nonce, ciphertext) \
             SELECT feed.feed, made.record_id, $1, made.key_version, made.nonce, made.ciphertext \
             FROM unnest($2::uuid[], $3::uuid[], $4::integer[], $5::bytea[], $6::bytea[]) \
               AS made (feed, record_id, key_version, nonce, ciphertext) \
             JOIN baukit_activity_feeds AS feed ON feed.feed = made.feed \
             ORDER BY feed.feed FOR KEY SHARE OF feed \
             ON CONFLICT (feed) DO NOTHING",
        )
        .bind(self.ring.ring().as_str())
        .bind(column(|key| key.feed))
        .bind(column(|key| key.record_id))
        .bind(new.iter().map(|key| key.key_version).collect::<Vec<_>>())
        .bind(bytes(|key| &key.field.nonce))
        .bind(bytes(|key| &key.field.ciphertext))
        .execute(&self.pool)
        .await
        .map_err(|error| RowWriteError::from_database(error, FOREIGN_KEY))?;
        Ok(())
    }
}

/// The rows of `baukit_activity_feed_keys`, for the
/// [`KeyRotation`](baukit_credential_vault::managed::KeyRotation) of the ring that seals them.
#[derive(Clone, Copy, Debug, Default)]
pub struct ActivityFeedKeyRows;

impl SealedRows<PostgresKeyRingStep> for ActivityFeedKeyRows {
    type Cursor = Uuid;

    async fn count_by_version(
        &self,
        step: &mut PostgresKeyRingStep,
    ) -> Result<BTreeMap<i32, u64>, ManagedKeyError> {
        step.count_rows(
            "SELECT key_version, count(*) FROM baukit_activity_feed_keys WHERE ring = $1 \
             GROUP BY key_version",
        )
        .await
    }

    async fn reseal(
        &self,
        step: &mut PostgresKeyRingStep,
        keys: &RingKeys,
        after: Option<&Uuid>,
        limit: u32,
    ) -> Result<ResealBatch<Uuid>, ManagedKeyError> {
        let rows: Vec<KeyColumns> = sqlx::query_as(
            "SELECT feed, record_id, ring, key_version, nonce, ciphertext \
             FROM baukit_activity_feed_keys WHERE ring = $1 AND key_version < $2 AND feed > $3 \
             ORDER BY feed LIMIT $4 FOR UPDATE SKIP LOCKED",
        )
        .bind(keys.ring().as_str())
        .bind(keys.active_version())
        .bind(after.copied().unwrap_or_default())
        .bind(i64::from(limit))
        .fetch_all(step.connection())
        .await?;
        let mut batch = ResealBatch::after_rows(&rows, limit, |(feed, ..)| *feed);
        for row in rows {
            let (feed, read) = record(row);
            let Some(new) = keys.seal_again_for(feed, &read)?.and_then(NewKey::of) else {
                batch.unopenable = batch.unopenable.saturating_add(1);
                continue;
            };
            let written = sqlx::query(
                "UPDATE baukit_activity_feed_keys \
                 SET record_id = $3, key_version = $4, nonce = $5, ciphertext = $6 \
                 WHERE feed = $1 AND record_id = $2",
            )
            .bind(feed)
            .bind(read.record_id)
            .bind(new.record_id)
            .bind(new.key_version)
            .bind(new.field.nonce)
            .bind(new.field.ciphertext)
            .execute(step.connection())
            .await?;
            batch.resealed = batch.resealed.saturating_add(written.rows_affected());
        }
        Ok(batch)
    }
}
