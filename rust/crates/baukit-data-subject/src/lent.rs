use baukit_core::error_text::database_error_without_values;

/// Logs the name of a product call that left a transaction which cannot commit. The error itself has
/// no name, and the callers of this crate hide its text.
pub(crate) fn warn_of(hook: &'static str) -> impl FnOnce(&sqlx::Error) {
    move |error| {
        tracing::warn!(
            hook,
            error = database_error_without_values(error),
            "a hook left a transaction that cannot commit"
        );
    }
}
