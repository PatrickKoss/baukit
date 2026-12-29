use baukit_auth::chosen_objects::{
    SelectableObject, SelectableObjects, SelectableObjectsError, SelectablePage, SelectableQuery,
};
use baukit_core::pagination::{Page, PageKey, PageParams, PaginationError};
use jiff_sqlx::Timestamp as StoredTimestamp;
use sqlx::PgPool;
use uuid::Uuid;

use {{ context.app_crate }}_ports::activity::ITEM_TARGET;

use crate::{credentials, sync_owner_id};

/// The items that a credential can be limited to. It takes effect once the permissions of the items
/// are `within("item")`.
#[derive(Clone, Debug)]
pub struct SelectableItems {
    pool: PgPool,
}

impl SelectableItems {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn read_error(error: sqlx::Error) -> SelectableObjectsError {
    SelectableObjectsError::new(error)
}

fn page_error(error: PaginationError) -> SelectableObjectsError {
    match error {
        PaginationError::InvalidCursor => SelectableObjectsError::InvalidCursor,
        other => SelectableObjectsError::new(other),
    }
}

impl SelectableObjects for SelectableItems {
    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn named(
        &self,
        owner_id: Uuid,
        object_type: &str,
        ids: &[Uuid],
    ) -> Result<Vec<SelectableObject>, SelectableObjectsError> {
        if object_type != ITEM_TARGET {
            return Ok(Vec::new());
        }
        let mut connection = baukit_ops::acquire(&self.pool).await.map_err(read_error)?;
        let subject = credentials::subject(&mut connection, owner_id)
            .await
            .map_err(read_error)?;
        let Some(subject) = subject else {
            return Ok(Vec::new());
        };
        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT id, name FROM items
             WHERE owner_id = $1 AND id = ANY($2) AND deleted_at IS NULL",
        )
        .bind(sync_owner_id(&subject))
        .bind(ids)
        .fetch_all(&mut *connection)
        .await
        .map_err(read_error)?;
        let named = rows
            .into_iter()
            .map(|(id, name)| SelectableObject { id, name });
        Ok(named.collect())
    }

    #[tracing::instrument(skip_all, err(level = "warn"))]
    async fn page(
        &self,
        owner_id: Uuid,
        object_type: &str,
        query: SelectableQuery<'_>,
    ) -> Result<SelectablePage, SelectableObjectsError> {
        if object_type != ITEM_TARGET {
            return Ok(SelectablePage::default());
        }
        let params = PageParams {
            cursor: query.cursor.map(str::to_owned),
            ..PageParams::default()
        };
        let after = params
            .decode_cursor(&query.search)
            .map_err(page_error)?
            .map(|cursor| cursor.page_key::<jiff::Timestamp>())
            .transpose()
            .map_err(page_error)?;
        let (before, before_id) = after
            .map(|key| (StoredTimestamp::from(key.value), key.id))
            .unzip();
        let mut connection = baukit_ops::acquire(&self.pool).await.map_err(read_error)?;
        let subject = credentials::subject(&mut connection, owner_id)
            .await
            .map_err(read_error)?;
        let Some(subject) = subject else {
            return Ok(SelectablePage::default());
        };
        let rows: Vec<(Uuid, String, StoredTimestamp)> = sqlx::query_as(
            "SELECT id, name, created_at FROM items
             WHERE owner_id = $1 AND deleted_at IS NULL
               AND ($2::text IS NULL OR strpos(lower(name), lower($2)) > 0)
               AND ($3::timestamptz IS NULL OR (created_at, id) < ($3, $4))
             ORDER BY created_at DESC, id DESC
             LIMIT $5",
        )
        .bind(sync_owner_id(&subject))
        .bind(query.search)
        .bind(before)
        .bind(before_id)
        .bind(params.fetch_limit().map_err(page_error)?)
        .fetch_all(&mut *connection)
        .await
        .map_err(read_error)?;
        let page = Page::from_rows(rows, &params, &query.search, |(id, _, created_at)| {
            PageKey::new(created_at.to_jiff().to_string(), *id)
        })
        .map_err(page_error)?;
        Ok(SelectablePage {
            items: page
                .items
                .into_iter()
                .map(|(id, name, _)| SelectableObject { id, name })
                .collect(),
            next_cursor: page.next_cursor,
        })
    }
}
