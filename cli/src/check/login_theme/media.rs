//! Decides which `@media` blocks apply to a view of the page.

use super::{css::split, selector::Match};

const PIXELS_PER_EM: f64 = 16.0;

/// Settings of a visitor that the check does not assume. A rule for them does not apply.
const OPTIONAL_FEATURES: &[&str] = &[
    "forced-colors",
    "inverted-colors",
    "prefers-contrast",
    "prefers-reduced-motion",
    "prefers-reduced-transparency",
];

/// The device that shows the page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub device: Mode,
    /// The `color-scheme` that a script writes into the `style` of `html`.
    pub scheme: Option<Mode>,
    pub width: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Light,
    Dark,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn other(self) -> Self {
        match self {
            Self::Light => Self::Dark,
            Self::Dark => Self::Light,
        }
    }
}

pub fn all_match(conditions: &[String], view: View) -> Match {
    conditions
        .iter()
        .map(|condition| any_query(condition, view))
        .min()
        .unwrap_or(Match::Yes)
}

fn any_query(condition: &str, view: View) -> Match {
    split(&condition.to_ascii_lowercase(), ',')
        .into_iter()
        .map(|query| one_query(query, view))
        .max()
        .unwrap_or(Match::Yes)
}

fn one_query(query: &str, view: View) -> Match {
    let mut words = split(query, ' ').into_iter().peekable();
    let is_negated = words.next_if_eq(&"not").is_some();
    let _ = words.next_if_eq(&"only");
    let mut result = Match::Yes;
    for word in words {
        let part = match word {
            "and" | "all" | "screen" => Match::Yes,
            "print" | "speech" => Match::No,
            word => word
                .strip_prefix('(')
                .and_then(|word| word.strip_suffix(')'))
                .map_or(Match::Unknown, |feature| feature_matches(feature, view)),
        };
        result = result.min(part);
    }
    if is_negated { result.not() } else { result }
}

fn feature_matches(feature: &str, view: View) -> Match {
    if let Some(matches) = width_range(feature, view.width) {
        return matches.into();
    }
    let (name, value) = match feature.split_once(':') {
        Some((name, value)) => (name.trim(), value.trim()),
        None => (feature.trim(), ""),
    };
    match (name, value) {
        ("prefers-color-scheme", scheme) => (scheme == view.device.name()).into(),
        ("min-width", width) => {
            length(width).map_or(Match::Unknown, |min| (view.width >= min).into())
        }
        ("max-width", width) => {
            length(width).map_or(Match::Unknown, |max| (view.width <= max).into())
        }
        (name, value) if OPTIONAL_FEATURES.contains(&name) => {
            matches!(value, "none" | "no-preference").into()
        }
        _ => Match::Unknown,
    }
}

/// Reads `width >= 600px`.
fn width_range(feature: &str, width: f64) -> Option<bool> {
    let compared = feature.trim().strip_prefix("width")?.trim();
    let split_at = compared.find(|character: char| !matches!(character, '<' | '>' | '='))?;
    let (operator, limit) = compared.split_at(split_at);
    let limit = length(limit.trim())?;
    match operator {
        ">=" => Some(width >= limit),
        ">" => Some(width > limit),
        "<=" => Some(width <= limit),
        "<" => Some(width < limit),
        _ => None,
    }
}

fn length(value: &str) -> Option<f64> {
    if let Some(pixels) = value.strip_suffix("px") {
        return pixels.parse().ok();
    }
    let ems = value
        .strip_suffix("rem")
        .or_else(|| value.strip_suffix("em"))?;
    ems.parse::<f64>().ok().map(|ems| ems * PIXELS_PER_EM)
}
