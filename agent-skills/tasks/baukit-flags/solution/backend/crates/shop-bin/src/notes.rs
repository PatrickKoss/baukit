use baukit_flags::{EvaluationContext, FlagPort as _, Flags};

use crate::flag_keys;

/// Whether `subject` sees the notes of an item.
pub async fn notes_enabled(flags: &Flags, subject: &str) -> bool {
    let context = EvaluationContext::for_subject(subject);
    flags.flag(flag_keys::ITEM_NOTES, &context).await.value
}

#[cfg(test)]
mod tests {
    use baukit_flags::StaticFlags;

    use super::*;

    #[tokio::test]
    async fn notes_follow_the_flag() {
        let on = Flags::Static(StaticFlags::new().with_value("item-notes", true));
        assert!(notes_enabled(&on, "user-1").await);
        assert!(!notes_enabled(&Flags::Static(StaticFlags::new()), "user-1").await);
    }
}
