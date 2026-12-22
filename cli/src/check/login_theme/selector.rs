//! Matches selectors against one element of the login page and its ancestors.

use super::css::{arguments, split};
use super::page::Element;

/// `Unknown` when the page model cannot tell, such as for `:last-child` or a sibling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Match {
    No,
    Unknown,
    Yes,
}

impl Match {
    pub fn not(self) -> Self {
        match self {
            Self::No => Self::Yes,
            Self::Unknown => Self::Unknown,
            Self::Yes => Self::No,
        }
    }

    fn all(matches: impl IntoIterator<Item = Self>) -> Self {
        matches.into_iter().min().unwrap_or(Self::Yes)
    }

    fn any(matches: impl IntoIterator<Item = Self>) -> Self {
        matches.into_iter().max().unwrap_or(Self::No)
    }
}

impl From<bool> for Match {
    fn from(matches: bool) -> Self {
        if matches { Self::Yes } else { Self::No }
    }
}

/// Ids, then classes, attributes and states, then tags.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Specificity(usize, usize, usize);

impl Specificity {
    fn plus(self, other: Self) -> Self {
        Self(
            self.0.saturating_add(other.0),
            self.1.saturating_add(other.1),
            self.2.saturating_add(other.2),
        )
    }
}

const ID: Specificity = Specificity(1, 0, 0);
const CLASS: Specificity = Specificity(0, 1, 0);
const TAG: Specificity = Specificity(0, 0, 1);
const NOTHING: Specificity = Specificity(0, 0, 0);

/// States the measured page is not in.
const OTHER_STATES: &[&str] = &[
    "-webkit-autofill",
    "active",
    "autofill",
    "checked",
    "disabled",
    "focus",
    "focus-visible",
    "focus-within",
    "indeterminate",
    "invalid",
    "placeholder-shown",
    "target",
    "user-invalid",
    "visited",
];

/// The same for states that an attribute names.
const OTHER_ATTRIBUTES: &[&str] = &[
    "aria-busy",
    "aria-disabled",
    "aria-expanded",
    "aria-invalid",
    "disabled",
    "hidden",
    "readonly",
];

/// The theme script writes the mode that the application asks for into it.
const MODE_ATTRIBUTE: &str = "data-baukit-theme";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Combinator {
    Descendant,
    Child,
    Sibling,
}

#[derive(Debug, Clone)]
pub struct Selector {
    /// From left to right. The combinator stands before its compound.
    compounds: Vec<(Combinator, Vec<Simple>)>,
}

#[derive(Debug, Clone)]
enum Simple {
    Any,
    Tag(String),
    Id(String),
    Class(String),
    /// The name, and the value for `=`.
    Attribute(String, Option<String>),
    /// An attribute compared with `^=` and the like.
    AttributePart(String),
    Not(Vec<Selector>),
    Is(Vec<Selector>),
    Where(Vec<Selector>),
    State(String),
    /// A pseudo-element is not the element itself.
    Part,
    Unread,
}

impl Selector {
    pub fn parse(text: &str) -> Self {
        let mut compounds = Vec::new();
        let mut combinator = Combinator::Descendant;
        let spaced = spaced_combinators(text);
        for word in split(&spaced, ' ') {
            match word {
                ">" => combinator = Combinator::Child,
                "+" | "~" => combinator = Combinator::Sibling,
                word => {
                    compounds.push((combinator, compound(word)));
                    combinator = Combinator::Descendant;
                }
            }
        }
        Self { compounds }
    }

    fn parse_list(text: &str) -> Vec<Self> {
        split(text, ',').into_iter().map(Self::parse).collect()
    }

    pub fn specificity(&self) -> Specificity {
        self.compounds
            .iter()
            .flat_map(|(_, simples)| simples)
            .map(Simple::specificity)
            .fold(NOTHING, Specificity::plus)
    }

    /// The `data-` attributes that a script has to set before the selector matches.
    pub fn marks(&self) -> Vec<&str> {
        self.compounds
            .iter()
            .flat_map(|(_, simples)| simples)
            .flat_map(|simple| match simple {
                Simple::Attribute(name, _) | Simple::AttributePart(name) if is_mark(name) => {
                    vec![name.as_str()]
                }
                Simple::Is(inner) | Simple::Where(inner) => {
                    inner.iter().flat_map(Self::marks).collect()
                }
                _ => Vec::new(),
            })
            .collect()
    }

    /// Matches the last element of `path`, which starts at `html`.
    pub fn matches(&self, path: &[Element], hover: bool) -> Match {
        matches_from(&self.compounds, path, hover)
    }
}

fn matches_from(compounds: &[(Combinator, Vec<Simple>)], path: &[Element], hover: bool) -> Match {
    let Some(((combinator, simples), left)) = compounds.split_last() else {
        return Match::Yes;
    };
    let Some((_, ancestors)) = path.split_last() else {
        return Match::No;
    };
    let here = Match::all(simples.iter().map(|simple| simple.matches(path, hover)));
    if here == Match::No || left.is_empty() {
        return here;
    }
    let before = match combinator {
        Combinator::Child => matches_from(left, ancestors, hover),
        Combinator::Descendant => Match::any(
            (1..=ancestors.len())
                .filter_map(|length| ancestors.get(..length))
                .map(|path| matches_from(left, path, hover)),
        ),
        Combinator::Sibling => Match::Unknown,
    };
    here.min(before)
}

impl Simple {
    fn specificity(&self) -> Specificity {
        match self {
            Self::Any | Self::Where(_) => NOTHING,
            Self::Tag(_) | Self::Part => TAG,
            Self::Id(_) => ID,
            Self::Class(_)
            | Self::Attribute(..)
            | Self::AttributePart(_)
            | Self::State(_)
            | Self::Unread => CLASS,
            Self::Not(inner) | Self::Is(inner) => inner
                .iter()
                .map(Selector::specificity)
                .max()
                .unwrap_or_default(),
        }
    }

    fn matches(&self, path: &[Element], hover: bool) -> Match {
        let Some(element) = path.last() else {
            return Match::No;
        };
        let any = |inner: &[Selector]| {
            Match::any(inner.iter().map(|selector| selector.matches(path, hover)))
        };
        match self {
            Self::Any => Match::Yes,
            Self::Tag(tag) => (element.tag == tag).into(),
            Self::Id(id) => (element.id == id).into(),
            Self::Class(class) => element.has_class(class).into(),
            Self::Attribute(name, value) => attribute_matches(element, name, value.as_deref()),
            Self::AttributePart(name) if is_other_state(name) => Match::No,
            Self::AttributePart(_) => Match::Unknown,
            Self::Not(inner) => any(inner).not(),
            Self::Is(inner) | Self::Where(inner) => any(inner),
            Self::State(state) => match state.as_str() {
                "root" => (path.len() == 1).into(),
                "hover" => hover.into(),
                "link" | "any-link" => (element.tag == "a").into(),
                state if OTHER_STATES.contains(&state) => Match::No,
                _ => Match::Unknown,
            },
            Self::Part => Match::No,
            Self::Unread => Match::Unknown,
        }
    }
}

fn is_mark(attribute: &str) -> bool {
    attribute.starts_with("data-") && attribute != MODE_ATTRIBUTE
}

/// A script sets a `data-` attribute, so the page does not have it at first.
fn is_other_state(attribute: &str) -> bool {
    is_mark(attribute) || OTHER_ATTRIBUTES.contains(&attribute)
}

/// Knows the attributes that decide on a color in Keycloak's page. The page may have others.
fn attribute_matches(element: &Element, name: &str, value: Option<&str>) -> Match {
    let actual = match name {
        "class" => Some(element.classes.as_str()),
        "id" => Some(element.id),
        "type" => match element.tag {
            "input" => Some("text"),
            "button" => Some("submit"),
            _ => None,
        },
        MODE_ATTRIBUTE => element.mode,
        name if is_other_state(name) => None,
        _ => return Match::Unknown,
    };
    match (actual, value) {
        (Some(actual), Some(value)) => (actual == value).into(),
        (actual, None) => actual.is_some_and(|actual| !actual.is_empty()).into(),
        (None, Some(_)) => Match::No,
    }
}

/// Puts spaces around `>`, `+` and `~` outside of brackets.
fn spaced_combinators(text: &str) -> String {
    let mut depth = 0_usize;
    let mut spaced = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '(' | '[' => depth = depth.saturating_add(1),
            ')' | ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 && matches!(character, '>' | '+' | '~') {
            spaced.extend([' ', character, ' ']);
        } else {
            spaced.push(character);
        }
    }
    spaced
}

fn compound(word: &str) -> Vec<Simple> {
    let mut simples = Vec::new();
    let mut rest = word;
    while !rest.is_empty() {
        let (simple, after) = first_simple(rest);
        simples.push(simple);
        rest = after;
    }
    simples
}

fn first_simple(text: &str) -> (Simple, &str) {
    if let Some(after) = text.strip_prefix('*') {
        return (Simple::Any, after);
    }
    if let Some(after) = text.strip_prefix('.') {
        let (name, rest) = identifier(after);
        return (named(name, Simple::Class), rest);
    }
    if let Some(after) = text.strip_prefix('#') {
        let (name, rest) = identifier(after);
        return (named(name, Simple::Id), rest);
    }
    if text.starts_with("::") {
        return (Simple::Part, "");
    }
    if let Some(after) = text.strip_prefix(':') {
        return pseudo_class(after);
    }
    if let Some(after) = text.strip_prefix('[') {
        let (condition, rest) = after.split_once(']').unwrap_or((after, ""));
        return (attribute(condition), rest);
    }
    let (name, rest) = identifier(text);
    if name.is_empty() {
        (Simple::Unread, "")
    } else {
        (Simple::Tag(name.to_ascii_lowercase()), rest)
    }
}

/// Reads what stands in the brackets of `[name='value']`.
fn attribute(condition: &str) -> Simple {
    let (name, rest) = identifier(condition.trim());
    let name = name.to_ascii_lowercase();
    let rest = rest.trim();
    if rest.is_empty() {
        return Simple::Attribute(name, None);
    }
    match rest.strip_prefix('=') {
        Some(value) => {
            let value = value.trim().trim_matches(['"', '\'']);
            Simple::Attribute(name, Some(value.to_owned()))
        }
        None => Simple::AttributePart(name),
    }
}

fn named(name: &str, simple: impl Fn(String) -> Simple) -> Simple {
    if name.is_empty() {
        Simple::Unread
    } else {
        simple(name.to_owned())
    }
}

fn pseudo_class(text: &str) -> (Simple, &str) {
    let (name, rest) = identifier(text);
    if let Some(inside) = rest.strip_prefix('(') {
        let Some((inner, rest)) = arguments(inside) else {
            return (Simple::Unread, "");
        };
        let simple = match name {
            "not" => Simple::Not(Selector::parse_list(inner)),
            "is" => Simple::Is(Selector::parse_list(inner)),
            "where" => Simple::Where(Selector::parse_list(inner)),
            _ => Simple::Unread,
        };
        return (simple, rest);
    }
    match name {
        "before" | "after" | "first-letter" | "first-line" => (Simple::Part, rest),
        name => (named(name, Simple::State), rest),
    }
}

fn identifier(text: &str) -> (&str, &str) {
    let end = text
        .find(|character: char| {
            !(character.is_alphanumeric() || character == '-' || character == '_')
        })
        .unwrap_or(text.len());
    text.split_at(end)
}
