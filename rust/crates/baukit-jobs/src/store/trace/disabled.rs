use std::future::{Future, ready};

use jiff::Timestamp;
use sqlx::{PgConnection, PgPool, Postgres, pool::PoolConnection, postgres::PgRow};

use super::{LeaseWrite, protocol};
use crate::{Job, JobLease, NewJob, StoreError};

#[derive(Clone, Debug, Default)]
pub(in crate::store) struct Tracer;

/// Without the feature no statement returns a sequence value.
#[derive(Clone, Copy, Debug)]
pub(in crate::store) struct TraceSeq;

impl TraceSeq {
    pub(in crate::store) const fn of(_row: &PgRow) -> Result<Self, StoreError> {
        Ok(Self)
    }
}

/// The connection a single-statement write runs on. Without the feature the
/// statement commits on its own, as it did before tracing existed.
pub(in crate::store) struct TraceTx(PoolConnection<Postgres>);

impl TraceTx {
    pub(in crate::store) fn conn(&mut self) -> &mut PgConnection {
        &mut self.0
    }

    pub(in crate::store) fn commit(self) -> impl Future<Output = Result<(), StoreError>> + Send {
        ready(Ok(()))
    }
}

impl Tracer {
    pub(in crate::store) const fn none() -> Self {
        Self
    }

    pub(in crate::store) const fn from_env(_process: &str) -> Result<Self, StoreError> {
        Ok(Self)
    }

    pub(in crate::store) fn prepare(
        &self,
        _pool: &PgPool,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        ready(Ok(()))
    }

    pub(in crate::store) async fn begin(&self, pool: &PgPool) -> Result<TraceTx, StoreError> {
        pool.acquire()
            .await
            .map(TraceTx)
            .map_err(StoreError::database)
    }

    pub(in crate::store) fn stamp_clock(&self, job: NewJob) -> impl Future<Output = NewJob> + Send {
        ready(job)
    }

    pub(in crate::store) fn enqueue(
        &self,
        _conn: &mut PgConnection,
        job: &Job,
        _seq: TraceSeq,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        protocol::enqueue(job.attempts);
        ready(Ok(()))
    }

    pub(in crate::store) fn claim(
        &self,
        _conn: &mut PgConnection,
        job: &Job,
        _seq: TraceSeq,
        _worker: &str,
        _now: Timestamp,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        protocol::claim(job.attempts);
        ready(Ok(()))
    }

    pub(in crate::store) fn sweeps(
        &self,
        _conn: &mut PgConnection,
        _worker: &str,
        rows: &[PgRow],
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        protocol::sweeps(rows.len());
        ready(Ok(()))
    }

    pub(in crate::store) fn lease_write(
        &self,
        _conn: &mut PgConnection,
        write: LeaseWrite,
        _lease: &JobLease,
        row: Option<&PgRow>,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        protocol::lease_write(write, row.is_some());
        ready(Ok(()))
    }

    pub(in crate::store) fn failure(
        &self,
        _conn: &mut PgConnection,
        _lease: &JobLease,
        retry: bool,
        row: Option<&PgRow>,
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        protocol::failure(row.is_some(), retry);
        ready(Ok(()))
    }

    pub(in crate::store) fn cancel_requests(
        &self,
        _conn: &mut PgConnection,
        rows: &[PgRow],
    ) -> impl Future<Output = Result<(), StoreError>> + Send {
        protocol::cancel_requests(rows.len());
        ready(Ok(()))
    }
}
