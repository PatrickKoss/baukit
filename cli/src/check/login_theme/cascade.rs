//! Works out the colors of an element from the stylesheets, as a browser does.

use std::collections::{BTreeMap, BTreeSet};

use super::{
    color::Color,
    css::{Declaration, Stylesheet, arguments, split},
    media::{self, Mode, View},
    page::Element,
    paint::{self, Layer},
    selector::{Match, Selector, Specificity},
};

/// Properties that change a text color or its background in a way the check does not work out,
/// with the values that change nothing.
const UNMEASURED: &[(&str, &[&str])] = &[
    ("-webkit-text-fill-color", &["currentcolor", "inherit"]),
    (
        "background-clip",
        &["border-box", "padding-box", "content-box"],
    ),
    (
        "-webkit-background-clip",
        &["border-box", "padding-box", "content-box"],
    ),
    ("filter", &["none"]),
    ("mix-blend-mode", &["normal"]),
];

/// Where a color comes from. The rules that Keycloak brings have no place in the repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub path: String,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Unreadable {
    pub reason: String,
    pub origin: Option<Origin>,
}

/// The rules of a theme, in the order of its stylesheets.
#[derive(Debug, Default)]
pub struct Cascade {
    rules: Vec<PreparedRule>,
}

#[derive(Debug)]
struct PreparedRule {
    path: Option<String>,
    media: Vec<String>,
    selectors: Vec<(String, Selector, Specificity)>,
    declarations: Vec<Declaration>,
}

/// The colors of one element.
#[derive(Debug, Clone)]
pub struct Colors {
    variables: BTreeMap<String, String>,
    pub text: Color,
    pub text_origin: Option<Origin>,
    /// From the bottom to the top.
    pub layers: Vec<Layer>,
    pub background_origin: Option<Origin>,
    pub opacity: f64,
}

struct Winner<'a> {
    rank: (bool, Specificity),
    declaration: &'a Declaration,
    path: Option<&'a str>,
}

impl Winner<'_> {
    fn origin(&self) -> Option<Origin> {
        origin(self.path, self.declaration)
    }

    fn unreadable(&self, reason: String) -> Unreadable {
        Unreadable {
            reason,
            origin: self.origin(),
        }
    }
}

fn origin(path: Option<&str>, declaration: &Declaration) -> Option<Origin> {
    path.map(|path| Origin {
        path: path.to_owned(),
        line: declaration.line,
    })
}

type Winners<'a> = BTreeMap<&'a str, Winner<'a>>;

impl Cascade {
    pub fn new(sheets: Vec<Stylesheet>) -> Self {
        let rules = sheets
            .into_iter()
            .flat_map(|sheet| {
                let path = sheet.path;
                sheet.rules.into_iter().map(move |rule| PreparedRule {
                    path: path.clone(),
                    media: rule.media,
                    selectors: rule
                        .selectors
                        .into_iter()
                        .map(|text| {
                            let selector = Selector::parse(&text);
                            let specificity = selector.specificity();
                            (text, selector, specificity)
                        })
                        .collect(),
                    declarations: rule
                        .declarations
                        .into_iter()
                        .filter(is_about_colors)
                        .collect(),
                })
            })
            .filter(|rule| !rule.declarations.is_empty())
            .collect();
        Self { rules }
    }

    /// The `data-` attributes that decide on a color in the theme's own rules.
    pub fn marks(&self) -> BTreeSet<&str> {
        self.rules
            .iter()
            .filter(|rule| rule.path.is_some())
            .flat_map(|rule| &rule.selectors)
            .flat_map(|(_, selector, _)| selector.marks())
            .collect()
    }

    /// The colors of every element of `path`, from `html` down.
    pub fn colors(
        &self,
        path: &[Element],
        view: View,
        hover: bool,
    ) -> Result<Vec<Colors>, Unreadable> {
        let mut found: Vec<Colors> = Vec::with_capacity(path.len());
        for length in 1..=path.len() {
            let element = path.get(..length).unwrap_or_default();
            let winners = self.winners(element, view, hover)?;
            let colors = match found.last() {
                Some(parent) => colors(&winners, parent)?,
                None => colors(&winners, &initial(&winners, view))?,
            };
            found.push(colors);
        }
        Ok(found)
    }

    fn winners(
        &self,
        path: &[Element],
        view: View,
        hover: bool,
    ) -> Result<Winners<'_>, Unreadable> {
        let mut winners = Winners::new();
        for rule in &self.rules {
            let matches: Vec<_> = rule
                .selectors
                .iter()
                .map(|(text, selector, specificity)| {
                    (selector.matches(path, hover), *specificity, text)
                })
                .filter(|(matches, ..)| *matches != Match::No)
                .collect();
            if matches.is_empty() {
                continue;
            }
            let media = media::all_match(&rule.media, view);
            if media == Match::No {
                continue;
            }
            let applied = matches
                .iter()
                .filter(|(matches, ..)| *matches == Match::Yes)
                .map(|(_, specificity, _)| *specificity)
                .max();
            let (Some(specificity), Match::Yes) = (applied, media) else {
                let what = match matches.first() {
                    Some((_, _, selector)) if applied.is_none() => format!("`{selector}`"),
                    _ => format!("`@media {}`", rule.media.join(" and ")),
                };
                return Err(Unreadable {
                    reason: format!("the check cannot tell whether {what} applies"),
                    origin: rule
                        .declarations
                        .first()
                        .and_then(|first| origin(rule.path.as_deref(), first)),
                });
            };
            for declaration in &rule.declarations {
                enter(&mut winners, declaration, specificity, rule.path.as_deref());
            }
        }
        Ok(winners)
    }
}

fn enter<'a>(
    winners: &mut Winners<'a>,
    declaration: &'a Declaration,
    specificity: Specificity,
    path: Option<&'a str>,
) {
    let rank = (declaration.important, specificity);
    let longhands: &[&'a str] = if declaration.property == "background" {
        &["background-color", "background-image", "background-clip"]
    } else {
        &[declaration.property.as_str()]
    };
    for property in longhands {
        if winners
            .get(property)
            .is_none_or(|current| current.rank <= rank)
        {
            winners.insert(
                property,
                Winner {
                    rank,
                    declaration,
                    path,
                },
            );
        }
    }
}

fn is_about_colors(declaration: &Declaration) -> bool {
    let property = declaration.property.as_str();
    property.starts_with("--")
        || matches!(
            property,
            "color"
                | "color-scheme"
                | "opacity"
                | "background"
                | "background-color"
                | "background-image"
        )
        || UNMEASURED.iter().any(|(name, _)| *name == property)
}

/// What `html` inherits: black text on white, or white on black where the page is dark. Keycloak
/// allows both in its `color-scheme` meta tag, so the device decides unless the theme does.
fn initial(winners: &Winners<'_>, view: View) -> Colors {
    let words: Vec<&str> = winners
        .get("color-scheme")
        .map(|winner| winner.declaration.value.split_whitespace().collect())
        .unwrap_or_default();
    let by_rule = match (words.contains(&"dark"), words.contains(&"light")) {
        (true, false) => Some(Mode::Dark),
        (false, true) => Some(Mode::Light),
        _ => None,
    };
    let (text, canvas) = match view.scheme.or(by_rule).unwrap_or(view.device) {
        Mode::Dark => (Color::WHITE, paint::DARK_CANVAS),
        Mode::Light => (Color::BLACK, Color::WHITE),
    };
    Colors {
        variables: BTreeMap::new(),
        text,
        text_origin: None,
        layers: vec![Layer::plain(canvas)],
        background_origin: None,
        opacity: 1.0,
    }
}

fn colors(winners: &Winners<'_>, parent: &Colors) -> Result<Colors, Unreadable> {
    for (property, harmless) in UNMEASURED {
        if let Some(winner) = winners.get(property)
            && winner.declaration.property == *property
            && !harmless.contains(&winner.declaration.value.as_str())
        {
            return Err(winner.unreadable(format!("the check does not measure `{property}`")));
        }
    }
    let scope = Scope { winners, parent };
    let (text, text_origin) = text_color(&scope)?;
    let (layers, background_origin) = background(&scope)?;
    Ok(Colors {
        variables: scope.variables(),
        text,
        text_origin,
        layers,
        background_origin,
        opacity: opacity(&scope)?,
    })
}

struct Scope<'a> {
    winners: &'a Winners<'a>,
    parent: &'a Colors,
}

impl Scope<'_> {
    fn variables(&self) -> BTreeMap<String, String> {
        let mut variables = self.parent.variables.clone();
        for name in self.winners.keys().filter(|name| name.starts_with("--")) {
            match self.variable(name, &mut Vec::new()) {
                Some(value) => variables.insert((*name).to_owned(), value),
                None => variables.remove(*name),
            };
        }
        variables
    }

    /// `None` for a variable that is not set, or whose own value does not resolve.
    fn variable(&self, name: &str, open: &mut Vec<String>) -> Option<String> {
        let Some(winner) = self.winners.get(name) else {
            return self.parent.variables.get(name).cloned();
        };
        match winner.declaration.value.as_str() {
            "inherit" | "unset" => return self.parent.variables.get(name).cloned(),
            "initial" => return None,
            _ => {}
        }
        if open.iter().any(|seen| seen == name) {
            return None;
        }
        open.push(name.to_owned());
        let value = self.substitute(&winner.declaration.value, open);
        open.pop();
        value
    }

    /// Replaces every `var()`. `None` when a variable has no value.
    fn substitute(&self, value: &str, open: &mut Vec<String>) -> Option<String> {
        let Some((before, after)) = value.split_once("var(") else {
            return Some(value.to_owned());
        };
        let (inside, rest) = arguments(after)?;
        let (name, fallback) = match inside.split_once(',') {
            Some((name, fallback)) => (name.trim(), Some(fallback.trim())),
            None => (inside.trim(), None),
        };
        let replaced = match (self.variable(name, open), fallback) {
            (Some(value), _) => value,
            (None, Some(fallback)) => self.substitute(fallback, open)?,
            (None, None) => return None,
        };
        Some(format!(
            "{before}{replaced}{}",
            self.substitute(rest, open)?
        ))
    }

    /// The value of a property, if one applies. As in a browser, a value with a variable that is
    /// not set counts as no value.
    fn value(&self, property: &str) -> Option<(&Winner<'_>, String)> {
        let winner = self.winners.get(property)?;
        let value = self.substitute(&winner.declaration.value, &mut Vec::new())?;
        Some((winner, value.trim().to_owned()))
    }
}

fn text_color(scope: &Scope<'_>) -> Result<(Color, Option<Origin>), Unreadable> {
    let inherited = (scope.parent.text, scope.parent.text_origin.clone());
    let Some((winner, value)) = scope.value("color") else {
        return Ok(inherited);
    };
    if matches!(
        value.to_ascii_lowercase().as_str(),
        "inherit" | "unset" | "currentcolor"
    ) {
        return Ok(inherited);
    }
    let color = Color::parse(&value)
        .ok_or_else(|| winner.unreadable(format!("the check cannot read the color `{value}`")))?;
    Ok((color, winner.origin()))
}

fn background(scope: &Scope<'_>) -> Result<(Vec<Layer>, Option<Origin>), Unreadable> {
    let mut layers = Vec::new();
    let mut origin = None;
    if let Some((winner, value)) = scope.value("background-color") {
        let color = if winner.declaration.property == "background" {
            split(&value, ',').last().map(|layer| paint::color(layer))
        } else {
            Some(paint::color(&value))
        };
        if let Some(color) = color
            .transpose()
            .map_err(|reason| winner.unreadable(reason))?
        {
            layers.extend(color.map(Layer::plain));
            origin = winner.origin();
        }
    }
    if let Some((winner, value)) = scope.value("background-image") {
        let images = paint::images(&value).map_err(|reason| winner.unreadable(reason))?;
        if !images.is_empty() {
            origin = winner.origin();
        }
        layers.extend(images);
    }
    Ok((layers, origin))
}

fn opacity(scope: &Scope<'_>) -> Result<f64, Unreadable> {
    let Some((winner, value)) = scope.value("opacity") else {
        return Ok(1.0);
    };
    paint::part(&value)
        .ok_or_else(|| winner.unreadable(format!("the check cannot read the opacity `{value}`")))
}
