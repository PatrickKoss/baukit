//! `max-without-model`: how many entries of the register may do without a model.

use super::{
    NAME, ProtocolsSection, REGISTER_RULE,
    register::{REGISTER, Register},
};
use crate::check::{CONFIG_FILE, Finding, exceptions::Settings};

const DEFAULT: usize = 0;

/// The raise itself: a note with its reason, or a finding when the reason is missing or explains
/// nothing.
pub(super) fn raise(section: &ProtocolsSection) -> Option<Finding> {
    let limit = section.max_without_model;
    let reason = section.max_without_model_reason.as_deref();
    if limit == DEFAULT {
        return reason.map(|_| {
            Finding::error(
                NAME,
                CONFIG_FILE,
                format!("`[protocols] max-without-model-reason` explains no raise, `max-without-model` is the default of {DEFAULT}; remove it"),
            )
        });
    }
    Some(
        match reason.map(str::trim).filter(|reason| !reason.is_empty()) {
            Some(reason) => Finding::note(
                NAME,
                CONFIG_FILE,
                format!("`[protocols] max-without-model = {limit}` (default {DEFAULT}): {reason}"),
            ),
            None => Finding::error(
                NAME,
                CONFIG_FILE,
                format!(
                    "`[protocols] max-without-model = {limit}` raises the default of {DEFAULT} without a `max-without-model-reason`"
                ),
            ),
        },
    )
}

/// Compares the limit with the register. An entry with a model of baukit has a model.
pub(super) fn compare(
    settings: &Settings<ProtocolsSection>,
    register: &Register,
) -> Option<Finding> {
    let limit = settings.own.max_without_model;
    let without: Vec<&str> = register
        .protocols
        .iter()
        .filter(|protocol| protocol.model.is_none())
        .map(|protocol| protocol.name.as_str())
        .collect();
    let count = without.len();
    if count > limit {
        return settings.at_level(
            REGISTER_RULE,
            REGISTER,
            format!(
                "entries without a `model`: {count}, at most {limit} are allowed by `[protocols] max-without-model`: {}; add a model, or raise the limit with a `max-without-model-reason`",
                without.join(", ")
            ),
        );
    }
    (count < limit && settings.runs(REGISTER_RULE)).then(|| {
        Finding::error(
            NAME,
            CONFIG_FILE,
            format!("`[protocols] max-without-model = {limit}` is higher than needed; lower it to {count}, the number of entries without a `model` in {REGISTER}"),
        )
    })
}
