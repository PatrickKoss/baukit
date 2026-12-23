//! Caps on library log targets whose lower levels carry personal data.

use tracing::level_filters::LevelFilter;

pub(crate) const RMCP_TARGET: &str = "rmcp";

/// Each target with the most verbose level at which it writes no tool argument, host or address.
const CAPPED_TARGETS: [(&str, LevelFilter); 6] = [
    (RMCP_TARGET, LevelFilter::INFO),
    ("hyper_util", LevelFilter::INFO),
    ("reqwest", LevelFilter::INFO),
    ("rustls", LevelFilter::INFO),
    ("rustls_platform_verifier", LevelFilter::OFF),
    ("tonic", LevelFilter::INFO),
];

/// Appends a cap for each listed target that `directives` would log below its cap.
///
/// A directive that names exactly the target wins. One that names a module of it, such as
/// `hyper_util::rt`, applies to that module only.
pub(crate) fn cap_libraries(directives: &str) -> String {
    let mut capped = directives.to_owned();
    for (target, cap) in CAPPED_TARGETS {
        if exceeds(directives, target, cap) {
            capped.push_str(&format!(",{target}={cap}"));
        }
    }
    capped
}

pub(crate) fn is_target_or_module(name: &str, target: &str) -> bool {
    name.strip_prefix(target)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
}

/// Whether the filter would let `target` log below `cap` without naming it. A filter
/// directive applies to every target that starts with its text, and the longest one wins.
fn exceeds(directives: &str, target: &str, cap: LevelFilter) -> bool {
    directives
        .split(',')
        .filter_map(target_and_level)
        .filter(|(prefix, _)| target.starts_with(prefix))
        .max_by_key(|(prefix, _)| prefix.len())
        .is_some_and(|(prefix, level)| prefix != target && level > cap)
}

/// The target prefix of a directive without a span, empty for a bare level.
fn target_and_level(directive: &str) -> Option<(&str, LevelFilter)> {
    let directive = directive.trim();
    if directive.is_empty() || directive.contains(['[', ']', '{', '}']) {
        return None;
    }
    if let Ok(level) = directive.parse() {
        return Some(("", level));
    }
    match directive.split_once('=') {
        Some((target, "")) => Some((target, LevelFilter::TRACE)),
        Some((target, level)) => Some((target, level.parse().ok()?)),
        None => Some((directive, LevelFilter::TRACE)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEBUG_CAPS: &str = "rmcp=info,hyper_util=info,reqwest=info,rustls=info,\
                              rustls_platform_verifier=off,tonic=info";

    #[test]
    fn a_global_debug_level_is_capped_for_every_listed_target() {
        assert_eq!(cap_libraries("debug"), format!("debug,{DEBUG_CAPS}"));
        assert_eq!(cap_libraries("info"), "info,rustls_platform_verifier=off");
    }

    #[test]
    fn caps_never_raise_a_quieter_filter() {
        for quiet in ["off", "orders=debug", ""] {
            assert_eq!(cap_libraries(quiet), quiet);
        }
        assert_eq!(cap_libraries("error"), "error,rustls_platform_verifier=off");
    }

    #[test]
    fn a_directive_that_names_the_target_wins() {
        let capped = cap_libraries("debug,hyper_util=trace,rmcp");
        assert!(!capped.contains("hyper_util=info"), "{capped}");
        assert!(!capped.contains("rmcp=info"), "{capped}");
        assert!(capped.contains("reqwest=info"), "{capped}");
        assert_eq!(cap_libraries(&capped), capped);
    }

    #[test]
    fn a_directive_for_another_name_or_a_module_keeps_the_cap() {
        for named in [
            "hyper",
            "hyper=trace",
            "hyper_util::rt=trace",
            "hyper_util_other=trace",
        ] {
            let capped = cap_libraries(&format!("debug,{named}"));
            assert!(capped.ends_with(DEBUG_CAPS), "{capped}");
        }
        assert!(cap_libraries("info,hyper=debug").contains("hyper_util=info"));
        assert!(cap_libraries("info,rustls=debug").contains("rustls_platform_verifier=off"));
    }

    #[test]
    fn a_target_name_ends_at_a_module_separator() {
        assert!(is_target_or_module("rmcp", RMCP_TARGET));
        assert!(is_target_or_module("rmcp::service", RMCP_TARGET));
        assert!(!is_target_or_module("rmcp_other", RMCP_TARGET));
    }
}
