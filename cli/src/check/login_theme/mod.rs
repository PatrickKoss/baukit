//! People have to read the login page in light and in dark. The check works out the colors of every
//! login theme as a browser does and compares each text with what lies behind it.

use std::fmt;

use anyhow::Result;
use serde::Deserialize;

use self::{
    cascade::{Colors, Origin, Unreadable},
    media::{Mode, View},
    page::{Element, PAIRS, Pair},
    paint::Painted,
    theme::Loaded,
};
use super::{
    CheckConfig, CheckContext, Finding, Rule,
    exceptions::{Place, Problem, Section, Settings},
    walk,
};

mod cascade;
mod color;
mod css;
mod media;
mod page;
mod paint;
mod selector;
mod theme;

const NAME: &str = "login-theme";
const CONTRAST: &str = "login-contrast";
/// WCAG 2.2, success criterion 1.4.3. The check holds large text to it too.
const MIN_RATIO: f64 = 4.5;
const DARK_CLASS: &str = " pf-v5-theme-dark";
/// A phone and a laptop, because a theme may change its background with the width.
const WIDTHS: [f64; 2] = [360.0, 1280.0];

/// `[login-theme]` has no keys of its own.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct LoginThemeSection {}

impl Section for LoginThemeSection {
    const CHECK: &'static str = NAME;
    const RULES: &'static [&'static str] = &[CONTRAST];
    type Target = PairTarget;
}

/// What a waiver names: `pair = "required-mark", mode = "dark"`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairTarget {
    #[serde(deserialize_with = "known_pair")]
    pub pair: String,
    pub mode: Mode,
}

fn known_pair<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    let name = String::deserialize(deserializer)?;
    let known: Vec<&str> = PAIRS.iter().map(|pair| pair.name).collect();
    if known.contains(&name.as_str()) {
        return Ok(name);
    }
    Err(serde::de::Error::custom(format!(
        "unknown pair `{name}`; known pairs: {}",
        known.join(", ")
    )))
}

impl fmt::Display for PairTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "pair `{}` in {}", self.pair, self.mode.name())
    }
}

pub struct LoginTheme;

impl Rule for LoginTheme {
    fn name(&self) -> &'static str {
        NAME
    }

    fn run(&self, context: &CheckContext<'_>) -> Result<Vec<Finding>> {
        let settings = &context.config.login_theme;
        if !settings.runs(CONTRAST) {
            return Ok(settings.findings(Vec::new()));
        }
        let mut problems = Vec::new();
        let mut others = Vec::new();
        for file in walk::files(context.root, theme::is_login_theme)? {
            match theme::load(context.root, &file)? {
                Loaded::Foreign { properties, parent } => others.push(Finding::note(
                    NAME,
                    properties,
                    format!(
                        "the theme builds on `{parent}` and not on `keycloak.v2`, so its contrast is not measured"
                    ),
                )),
                Loaded::Theme(theme) => {
                    others.extend(unread(settings, &theme));
                    let measured = measure(&theme);
                    problems.extend(measured.problems);
                    others.extend(pictures(&theme, &measured.on_picture));
                    others.extend(marks(&theme));
                }
            }
        }
        let mut findings = settings.findings(problems);
        findings.extend(others);
        Ok(findings)
    }

    fn exceptions(&self, config: &CheckConfig, unused_waivers: usize) -> Option<String> {
        config.login_theme.summary(unused_waivers)
    }
}

fn unread(settings: &Settings<LoginThemeSection>, theme: &theme::LoginTheme) -> Vec<Finding> {
    theme
        .unread
        .iter()
        .filter_map(|(origin, reason)| {
            let message = format!(
                "{CONTRAST}: the contrast of the theme `{}` is not certain, because {reason}",
                theme.name
            );
            let finding = settings.at_level(CONTRAST, &origin.path, message)?;
            Some(finding.at_line(origin.line))
        })
        .collect()
}

fn pictures(theme: &theme::LoginTheme, on_picture: &[&str]) -> Option<Finding> {
    (!on_picture.is_empty()).then(|| {
        Finding::note(
            NAME,
            theme.properties.as_str(),
            format!(
                "a picture lies behind these texts, so look at them yourself in light and in dark: {}",
                on_picture.join(", ")
            ),
        )
    })
}

fn marks(theme: &theme::LoginTheme) -> Option<Finding> {
    let marks: Vec<&str> = theme.cascade.marks().into_iter().collect();
    (!marks.is_empty()).then(|| {
        Finding::note(
            NAME,
            theme.properties.as_str(),
            format!(
                "a script sets these attributes, so look yourself at the colors that depend on them: {}",
                marks.join(", ")
            ),
        )
    })
}

/// How a visitor gets a mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    Device,
    Application,
}

/// One way to see the page in a mode.
#[derive(Debug, Clone, Copy)]
struct Visit {
    mode: Mode,
    choice: Choice,
    width: f64,
}

impl Visit {
    fn view(self, theme: &theme::LoginTheme) -> View {
        View {
            device: match self.choice {
                Choice::Device => self.mode,
                Choice::Application => self.mode.other(),
            },
            scheme: (self.choice == Choice::Application && theme.sets_color_scheme)
                .then_some(self.mode),
            width: self.width,
        }
    }

    fn html(self, theme: &theme::LoginTheme) -> Element {
        let is_marked =
            self.mode == Mode::Dark && (theme.follows_device || self.choice == Choice::Application);
        Element {
            tag: "html",
            id: "",
            classes: format!("login-pf{}", if is_marked { DARK_CLASS } else { "" }),
            mode: (self.choice == Choice::Application).then(|| self.mode.name()),
        }
    }

    fn describe(self) -> String {
        let width = self.width;
        match self.choice {
            Choice::Device => format!("at {width} pixels width"),
            Choice::Application => format!(
                "at {width} pixels width, when the application asks for {} on a device set to {}",
                self.mode.name(),
                self.mode.other().name()
            ),
        }
    }
}

#[derive(Default)]
struct Measured {
    problems: Vec<Problem<PairTarget>>,
    on_picture: Vec<&'static str>,
}

fn measure(theme: &theme::LoginTheme) -> Measured {
    let mut measured = Measured::default();
    for pair in PAIRS {
        for mode in [Mode::Light, Mode::Dark] {
            let results = visits(theme, mode).map(|visit| (visit, look(theme, pair, visit)));
            let mut worst: Option<(Visit, Text)> = None;
            for (visit, result) in results {
                match result {
                    Err(unreadable) => {
                        measured
                            .problems
                            .push(unreadable_pair(theme, pair, mode, &unreadable));
                        worst = None;
                        break;
                    }
                    Ok(text) if text.painted.picture => {
                        if !measured.on_picture.contains(&pair.name) {
                            measured.on_picture.push(pair.name);
                        }
                    }
                    Ok(text) => {
                        if worst
                            .as_ref()
                            .is_none_or(|(_, worst)| text.ratio < worst.ratio)
                        {
                            worst = Some((visit, text));
                        }
                    }
                }
            }
            if let Some((visit, text)) = worst.filter(|(_, text)| text.ratio < MIN_RATIO) {
                measured.problems.push(faint_pair(theme, pair, visit, text));
            }
        }
    }
    measured
}

fn visits(theme: &theme::LoginTheme, mode: Mode) -> impl Iterator<Item = Visit> + use<> {
    let choices: &[Choice] = if theme.takes_mode {
        &[Choice::Device, Choice::Application]
    } else {
        &[Choice::Device]
    };
    choices.iter().flat_map(move |choice| {
        WIDTHS.into_iter().map(move |width| Visit {
            mode,
            choice: *choice,
            width,
        })
    })
}

/// A text as a visitor sees it.
struct Text {
    ratio: f64,
    painted: Painted,
    color: Option<Origin>,
    background: Option<Origin>,
}

fn look(theme: &theme::LoginTheme, pair: &Pair, visit: Visit) -> Result<Text, Unreadable> {
    let mut path = vec![visit.html(theme)];
    path.extend(pair.elements());
    let colors = theme.cascade.colors(&path, visit.view(theme), pair.hover)?;
    let painted = paint::painted(&colors);
    let picture = painted.iter().any(|painted| painted.picture);
    let (ratio, worst) = paint::worst(&painted).ok_or_else(|| Unreadable {
        reason: "nothing lies behind the text".to_owned(),
        origin: None,
    })?;
    Ok(Text {
        ratio,
        painted: Painted { picture, ..worst },
        color: colors.last().and_then(|text| text.text_origin.clone()),
        background: background_origin(&colors),
    })
}

fn background_origin(path: &[Colors]) -> Option<Origin> {
    path.iter()
        .rev()
        .find(|element| !element.layers.is_empty())
        .and_then(|element| element.background_origin.clone())
}

fn unreadable_pair(
    theme: &theme::LoginTheme,
    pair: &Pair,
    mode: Mode,
    unreadable: &Unreadable,
) -> Problem<PairTarget> {
    Problem::new(
        CONTRAST,
        target(pair, mode),
        place(theme, unreadable.origin.as_ref()),
        format!(
            "cannot measure the contrast in the theme `{}`: {}; write a plain color that the check can read",
            theme.name, unreadable.reason
        ),
    )
}

fn faint_pair(
    theme: &theme::LoginTheme,
    pair: &Pair,
    visit: Visit,
    text: Text,
) -> Problem<PairTarget> {
    let Text {
        ratio,
        painted,
        color,
        background,
    } = text;
    let shown = (ratio * 100.0).floor() / 100.0;
    let first = color.as_ref().or(background.as_ref());
    let problem = Problem::new(
        CONTRAST,
        target(pair, visit.mode),
        place(theme, first),
        format!(
            "{} on {} has a contrast of {shown:.2} in the theme `{}` {}; it needs {MIN_RATIO}",
            painted.text,
            painted.ground,
            theme.name,
            visit.describe()
        ),
    );
    match background {
        Some(background) if color.is_some() => {
            problem.also_at(Place::line(background.path, background.line))
        }
        _ => problem,
    }
}

fn target(pair: &Pair, mode: Mode) -> PairTarget {
    PairTarget {
        pair: pair.name.to_owned(),
        mode,
    }
}

/// A color that comes from Keycloak has no line of its own, so the theme stands for it.
fn place(theme: &theme::LoginTheme, origin: Option<&Origin>) -> Place {
    match origin {
        Some(origin) => Place::line(origin.path.as_str(), origin.line),
        None => Place::file(theme.properties.as_str()),
    }
}

#[cfg(test)]
mod tests;
