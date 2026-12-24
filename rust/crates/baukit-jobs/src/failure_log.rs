//! The log lines of jobs that failed.

use std::time::Duration;

use uuid::Uuid;

/// Logged in place of an error text that is no code.
const UNCLASSIFIED: &str = "unclassified";
/// `last_error` of a job whose last attempt went to a deferral past the free ones.
pub(crate) const DEFERRAL_LIMIT_REACHED: &str = "deferral_limit_reached";
const MAX_ERROR_CODE_CHARS: usize = 48;

/// A failed attempt whose outcome the store has recorded.
#[derive(Debug)]
pub(crate) struct FailedAttempt<'a> {
    pub(crate) job_id: Uuid,
    pub(crate) job_kind: &'a str,
    pub(crate) attempt: i64,
    pub(crate) max_attempts: i64,
    /// Written to the log only when it is a code.
    pub(crate) last_error: &'a str,
}

impl FailedAttempt<'_> {
    pub(crate) fn log_final(&self) {
        tracing::warn!(
            job_id = %self.job_id,
            job_kind = self.job_kind,
            job_attempt = self.attempt,
            job_max_attempts = self.max_attempts,
            error_code = error_code(self.last_error),
            "job failed"
        );
    }

    pub(crate) fn log_retry(&self, delay: Duration) {
        tracing::info!(
            job_id = %self.job_id,
            job_kind = self.job_kind,
            job_attempt = self.attempt,
            job_max_attempts = self.max_attempts,
            error_code = error_code(self.last_error),
            retry_in_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
            "job attempt failed, the job runs again"
        );
    }
}

/// `text` when it is lower-case snake case of at most [`MAX_ERROR_CODE_CHARS`] characters,
/// otherwise [`UNCLASSIFIED`].
pub(crate) fn error_code(text: &str) -> &str {
    let is_code = text.len() <= MAX_ERROR_CODE_CHARS
        && text.starts_with(|first: char| first.is_ascii_lowercase())
        && text.split('_').all(is_code_word);
    if is_code { text } else { UNCLASSIFIED }
}

fn is_code_word(word: &str) -> bool {
    !word.is_empty()
        && word
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::{MAX_ERROR_CODE_CHARS, UNCLASSIFIED, error_code};

    #[test]
    fn codes_are_logged_as_they_are() {
        let longest = "a".repeat(MAX_ERROR_CODE_CHARS);
        for code in ["timeout", "provider_revoked", "http_404", &longest] {
            assert_eq!(error_code(code), code);
        }
    }

    #[test]
    fn every_other_text_is_unclassified() {
        let too_long = "a".repeat(MAX_ERROR_CODE_CHARS + 1);
        for text in [
            "",
            "_",
            "_timeout",
            "timeout_",
            "http__404",
            "404_not_found",
            "Timeout",
            "job timed out",
            "timeout\n",
            "provider-revoked",
            "ada@example.org",
            "größe_ungültig",
            "018f3f5e-7a51-7c3e-8f53-0d5b8f0a6a11",
            &too_long,
        ] {
            assert_eq!(error_code(text), UNCLASSIFIED, "{text:?}");
        }
    }
}
