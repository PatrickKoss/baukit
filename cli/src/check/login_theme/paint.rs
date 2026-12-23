//! Backgrounds: which colors can lie behind a text.

use super::{cascade::Colors, color::Color, css::split};

/// The page background of Chromium where the page is dark.
pub const DARK_CANVAS: Color = Color::gray(18.0 / 255.0);

const LAYOUT_WORDS: &[&str] = &[
    "/",
    "at",
    "auto",
    "border-box",
    "bottom",
    "center",
    "circle",
    "closest-corner",
    "closest-side",
    "contain",
    "content-box",
    "cover",
    "ellipse",
    "farthest-corner",
    "farthest-side",
    "fixed",
    "left",
    "local",
    "no-repeat",
    "none",
    "padding-box",
    "repeat",
    "repeat-x",
    "repeat-y",
    "right",
    "round",
    "scroll",
    "space",
    "to",
    "top",
];

/// One layer of a background.
#[derive(Debug, Clone, PartialEq)]
pub enum Layer {
    /// A plain color, or the colors a gradient runs through.
    Colors(Vec<Color>),
    Picture,
}

impl Layer {
    pub fn plain(color: Color) -> Self {
        Self::Colors(vec![color])
    }
}

/// The text color and the color behind it, both as painted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Painted {
    pub text: Color,
    pub ground: Color,
    /// A picture shows behind the text.
    pub picture: bool,
}

/// Every combination that the backgrounds of `path` can give the text of its last element.
pub fn painted(path: &[Colors]) -> Vec<Painted> {
    paint(path, Color::WHITE, false)
}

fn paint(path: &[Colors], behind: Color, picture: bool) -> Vec<Painted> {
    let Some((element, inner)) = path.split_first() else {
        return Vec::new();
    };
    let mut grounds = vec![(behind, picture)];
    for layer in &element.layers {
        grounds = match layer {
            Layer::Picture => grounds.iter().map(|(color, _)| (*color, true)).collect(),
            Layer::Colors(colors) => grounds
                .iter()
                .flat_map(|(ground, picture)| {
                    colors
                        .iter()
                        .map(move |color| (color.over(*ground), *picture && !color.is_opaque()))
                })
                .collect(),
        };
    }
    let fade = |color: Color| color.faded(element.opacity).over(behind);
    grounds
        .into_iter()
        .flat_map(|(ground, picture)| {
            if inner.is_empty() {
                vec![Painted {
                    text: element.text.over(ground),
                    ground,
                    picture,
                }]
            } else {
                paint(inner, ground, picture)
            }
        })
        .map(|painted| Painted {
            text: fade(painted.text),
            ground: fade(painted.ground),
            picture: painted.picture || (picture && element.opacity < 1.0),
        })
        .collect()
}

/// The lowest contrast. A gradient that is darker than the text at one end and lighter at the
/// other has a place where the text disappears.
pub fn worst(painted: &[Painted]) -> Option<(f64, Painted)> {
    let ratio = |painted: &Painted| painted.text.contrast(painted.ground);
    let is_on_darker = |painted: &Painted| painted.ground.luminance() < painted.text.luminance();
    let lowest = painted
        .iter()
        .min_by(|first, second| ratio(first).total_cmp(&ratio(second)))?;
    let crosses = painted.iter().any(is_on_darker) && !painted.iter().all(is_on_darker);
    Some((if crosses { 1.0 } else { ratio(lowest) }, *lowest))
}

/// The color of one background layer, if it names one.
pub fn color(layer: &str) -> Result<Option<Color>, String> {
    let mut found = None;
    for word in split(layer, ' ') {
        if let Some(color) = Color::parse(word) {
            found = Some(color);
        } else if !is_image(word) && !is_layout(word) && !is_default(word) {
            return Err(unread(word));
        }
    }
    Ok(found)
}

/// The images of a background from the bottom to the top.
pub fn images(value: &str) -> Result<Vec<Layer>, String> {
    let mut layers = Vec::new();
    for layer in split(value, ',').into_iter().rev() {
        for word in split(layer, ' ') {
            let Some((name, arguments)) =
                word.strip_suffix(')').and_then(|word| word.split_once('('))
            else {
                continue;
            };
            if name.ends_with("gradient") {
                layers.push(Layer::Colors(stops(arguments)?));
            } else if is_image(word) {
                layers.push(Layer::Picture);
            }
        }
    }
    Ok(layers)
}

fn stops(arguments: &str) -> Result<Vec<Color>, String> {
    let mut colors = Vec::new();
    for word in split(arguments, ',')
        .into_iter()
        .flat_map(|stop| split(stop, ' '))
    {
        if let Some(color) = Color::parse(word) {
            colors.push(color);
        } else if !is_layout(word) {
            return Err(unread(word));
        }
    }
    Ok(colors)
}

fn unread(word: &str) -> String {
    format!("the check cannot read the color `{word}`")
}

fn is_image(word: &str) -> bool {
    word.split_once('(').is_some_and(|(name, _)| {
        name.ends_with("gradient") || matches!(name, "url" | "image-set" | "-webkit-image-set")
    })
}

fn is_layout(word: &str) -> bool {
    LAYOUT_WORDS.contains(&word)
        || word.starts_with(['-', '+', '.'])
        || word.starts_with(|character: char| character.is_ascii_digit())
        || ["calc(", "min(", "max(", "clamp("]
            .iter()
            .any(|function| word.starts_with(function))
}

fn is_default(word: &str) -> bool {
    matches!(word, "initial" | "unset")
}

/// Reads `0.5` or `50%`.
pub fn part(value: &str) -> Option<f64> {
    let part = match value.strip_suffix('%') {
        Some(percent) => percent.parse::<f64>().ok()? / 100.0,
        None => value.parse::<f64>().ok()?,
    };
    part.is_finite().then(|| part.clamp(0.0, 1.0))
}
