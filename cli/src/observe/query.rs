//! Offline query checks and the caps every query `baukit observe` sends must stay under.

use std::sync::LazyLock;

use regex::Regex;

/// Longest window a query may cover.
pub const MAX_WINDOW_SECONDS: u64 = 24 * 60 * 60;
/// Window used when a block has `<window>` and the alert gives none.
pub const DEFAULT_WINDOW: &str = "15m";
/// Series kept from one PromQL result.
pub const MAX_SERIES: usize = 50;
/// Log lines one LogQL query may return.
pub const MAX_LOG_LINES: u32 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    PromQl,
    LogQl,
}

impl Language {
    #[must_use]
    pub fn from_fence(language: &str) -> Option<Self> {
        match language {
            "promql" => Some(Self::PromQl),
            "logql" => Some(Self::LogQl),
            _ => None,
        }
    }
}

static STREAM_SELECTOR: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    Regex::new(r#"\{\s*[A-Za-z_][A-Za-z0-9_]*\s*(?:=|!=|=~|!~)\s*"(?:\\.|[^"\\])*""#)
});

/// Why `query` cannot be valid in `language`, or `None` when its shape is sound.
///
/// PromQL gets balanced brackets and closed strings. LogQL gets the same plus a stream selector
/// with at least one matcher; there is no maintained Rust LogQL parser.
#[must_use]
pub fn shape_problem(language: Language, query: &str) -> Option<String> {
    if query.trim().is_empty() {
        return Some("the query is empty".to_owned());
    }
    if let Some(problem) = delimiter_problem(query) {
        return Some(problem);
    }
    if language == Language::LogQl {
        let has_selector = STREAM_SELECTOR
            .as_ref()
            .is_ok_and(|selector| selector.is_match(query));
        if !has_selector {
            return Some(
                "LogQL needs a stream selector such as {service=\"<service>\"}".to_owned(),
            );
        }
    }
    None
}

fn delimiter_problem(query: &str) -> Option<String> {
    let mut stack = Vec::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for character in query.chars() {
        if let Some(open) = quote {
            if escaped {
                escaped = false;
            } else if character == '\\' && open != '`' {
                escaped = true;
            } else if character == open {
                quote = None;
            }
            continue;
        }
        match character {
            '"' | '\'' | '`' => quote = Some(character),
            '(' | '[' | '{' => stack.push(character),
            ')' | ']' | '}' => {
                let expected = match character {
                    ')' => '(',
                    ']' => '[',
                    _ => '{',
                };
                if stack.pop() != Some(expected) {
                    return Some(format!("unbalanced `{character}`"));
                }
            }
            _ => {}
        }
    }
    if quote.is_some() {
        return Some("unclosed string".to_owned());
    }
    stack.last().map(|open| format!("unclosed `{open}`"))
}

/// Seconds in a Prometheus duration such as `15m` or `1h30m`.
#[must_use]
pub fn window_seconds(window: &str) -> Option<u64> {
    let mut total = 0_u64;
    let mut digits = String::new();
    for character in window.chars() {
        if character.is_ascii_digit() {
            digits.push(character);
            continue;
        }
        let unit = match character {
            's' => 1,
            'm' => 60,
            'h' => 60 * 60,
            'd' => 24 * 60 * 60,
            _ => return None,
        };
        let amount: u64 = digits.parse().ok()?;
        total = total.checked_add(amount.checked_mul(unit)?)?;
        digits.clear();
    }
    (digits.is_empty() && total > 0).then_some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observe_query_shapes() {
        let prom = r#"sum by (to) (increase(x{service="a"}[30m]))"#;
        assert_eq!(shape_problem(Language::PromQl, prom), None);
        assert_eq!(
            shape_problem(Language::PromQl, "sum(rate(x[5m])"),
            Some("unclosed `(`".to_owned())
        );
        assert_eq!(
            shape_problem(Language::PromQl, r#"x{a="b}"#),
            Some("unclosed string".to_owned())
        );
        assert_eq!(
            shape_problem(Language::PromQl, "x]"),
            Some("unbalanced `]`".to_owned())
        );
        let logql = r#"sum by (level) (count_over_time({service="a"} |= "error" [5m]))"#;
        assert_eq!(shape_problem(Language::LogQl, logql), None);
        assert!(shape_problem(Language::LogQl, r#"count_over_time(x[5m])"#).is_some());
    }

    #[test]
    fn observe_query_windows() {
        assert_eq!(window_seconds("15m"), Some(900));
        assert_eq!(window_seconds("1h30m"), Some(5400));
        assert_eq!(window_seconds("5"), None);
        assert_eq!(window_seconds("5w"), None);
        assert_eq!(window_seconds(""), None);
    }
}
