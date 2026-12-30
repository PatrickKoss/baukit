use std::{error::Error, fmt, sync::Arc};

use baukit_core::error_text::error_without_values;

/// The error of an adapter. Its debug text shows a database error without the values of a row.
#[derive(Clone)]
pub(super) struct AdapterError(Arc<dyn Error + Send + Sync>);

impl AdapterError {
    pub(super) fn new(error: impl Into<Box<dyn Error + Send + Sync>>) -> Self {
        Self(Arc::from(error.into()))
    }

    pub(super) fn as_source(&self) -> &(dyn Error + 'static) {
        self.0.as_ref()
    }
}

impl fmt::Debug for AdapterError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&error_without_values(self.as_source()), formatter)
    }
}
