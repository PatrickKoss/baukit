//! Loads a login theme the way Keycloak does: a property or file that a theme lacks comes from its
//! parent.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::Result;

use super::super::{relative, walk};
use super::{
    cascade::{Cascade, Origin},
    css::Stylesheet,
};

const BUILT_IN_PARENT: &str = "keycloak.v2";
const BUILT_IN_STYLES: &str = "css/styles.css";
const MODE_SCRIPT: &str = "js/theme-preferences.js";
const SETS_COLOR_SCHEME: &str = ".style.colorScheme";
const PATTERNFLY: &str = include_str!("patternfly.css");
const KEYCLOAK: &str = include_str!("keycloak.css");

/// A theme that builds on `keycloak.v2`.
pub struct LoginTheme {
    pub name: String,
    /// Its `theme.properties`, relative to the repository.
    pub properties: String,
    pub cascade: Cascade,
    /// Keycloak marks the page when the device is dark.
    pub follows_device: bool,
    /// The application can ask for a mode that differs from the device.
    pub takes_mode: bool,
    /// The script tells the browser about that mode, so its own colors follow.
    pub sets_color_scheme: bool,
    /// Parts of the theme that the check does not read, with the reason.
    pub unread: Vec<(Origin, String)>,
}

pub enum Loaded {
    Theme(LoginTheme),
    /// The theme builds on something else, so the page model does not fit.
    Foreign {
        properties: String,
        parent: String,
    },
}

pub fn is_login_theme(path: &Path) -> bool {
    path.ends_with("login/theme.properties")
}

/// One theme on the way from a theme to its last parent.
struct Ancestor {
    login: PathBuf,
    values: BTreeMap<String, String>,
}

pub fn load(root: &Path, properties: &Path) -> Result<Loaded> {
    let shown = relative(root, properties);
    let (ancestors, last_parent) = ancestors(properties)?;
    if last_parent != BUILT_IN_PARENT {
        return Ok(Loaded::Foreign {
            properties: shown,
            parent: last_parent,
        });
    }
    let value = |name: &str| {
        ancestors
            .iter()
            .find_map(|theme| theme.values.get(name))
            .map(String::as_str)
    };
    let mut unread = Vec::new();
    let whole_file = Origin {
        path: shown.clone(),
        line: 1,
    };
    if value("stylesCommon").is_some() {
        unread.push((
            whole_file.clone(),
            "`stylesCommon` replaces the stylesheet that the check knows".to_owned(),
        ));
    }
    let mut sheets = vec![Stylesheet::parse(None, PATTERNFLY)];
    for style in value("styles")
        .unwrap_or(BUILT_IN_STYLES)
        .split_whitespace()
    {
        match stylesheet(root, &ancestors, style)? {
            Some(sheet) => sheets.push(sheet),
            None => unread.push((
                whole_file.clone(),
                format!("the stylesheet `{style}` does not exist"),
            )),
        }
    }
    for sheet in &sheets {
        let path = sheet.path.as_deref().unwrap_or(&shown);
        unread.extend(sheet.unread.iter().map(|(line, what)| {
            let origin = Origin {
                path: path.to_owned(),
                line: *line,
            };
            (origin, format!("the check does not read `{what}`"))
        }));
    }
    let takes_mode = value("scripts")
        .unwrap_or_default()
        .split_whitespace()
        .any(|script| script == MODE_SCRIPT);
    let mode_script = match resource(&ancestors, MODE_SCRIPT) {
        Some(file) if takes_mode => walk::read_text(&file)?,
        _ => None,
    };
    Ok(Loaded::Theme(LoginTheme {
        name: theme_name(properties),
        properties: shown,
        cascade: Cascade::new(sheets),
        follows_device: value("darkMode") != Some("false"),
        takes_mode,
        sets_color_scheme: mode_script.is_some_and(|script| script.contains(SETS_COLOR_SCHEME)),
        unread,
    }))
}

/// The themes from `properties` up, and the name of the parent that this folder does not have.
fn ancestors(properties: &Path) -> Result<(Vec<Ancestor>, String)> {
    let mut found: Vec<Ancestor> = Vec::new();
    let mut next = properties.to_path_buf();
    loop {
        let Some(login) = next.parent().map(Path::to_path_buf) else {
            return Ok((found, String::new()));
        };
        let values = parse(&walk::read_text(&next)?.unwrap_or_default());
        let parent = values.get("parent").cloned().unwrap_or_default();
        let themes = login.parent().and_then(Path::parent).map(Path::to_path_buf);
        let is_repeated = found.iter().any(|theme| theme.login == login);
        found.push(Ancestor { login, values });
        let file = themes.map(|themes| themes.join(&parent).join("login/theme.properties"));
        match file {
            Some(file) if !parent.is_empty() && !is_repeated && file.is_file() => next = file,
            _ => return Ok((found, parent)),
        }
    }
}

fn theme_name(properties: &Path) -> String {
    properties
        .ancestors()
        .nth(2)
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn resource(ancestors: &[Ancestor], name: &str) -> Option<PathBuf> {
    ancestors
        .iter()
        .map(|theme| theme.login.join("resources").join(name))
        .find(|file| file.is_file())
}

fn stylesheet(root: &Path, ancestors: &[Ancestor], style: &str) -> Result<Option<Stylesheet>> {
    let Some(file) = resource(ancestors, style) else {
        return Ok((style == BUILT_IN_STYLES).then(|| Stylesheet::parse(None, KEYCLOAK)));
    };
    let source = walk::read_text(&file)?;
    Ok(source.map(|source| Stylesheet::parse(Some(relative(root, &file)), &source)))
}

/// Reads a Java properties file. A backslash at the end continues a line.
fn parse(source: &str) -> BTreeMap<String, String> {
    source
        .replace("\\\r\n", "")
        .replace("\\\n", "")
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with(['#', '!']))
        .filter_map(|line| line.split_once(['=', ':']))
        .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
        .collect()
}
