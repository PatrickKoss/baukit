//! CSS colors and the contrast ratio of WCAG 2.2.

use std::fmt;

const RED_WEIGHT: f64 = 0.2126;
const GREEN_WEIGHT: f64 = 0.7152;
const BLUE_WEIGHT: f64 = 0.0722;
const LINEAR_LIMIT: f64 = 0.04045;
const FLARE: f64 = 0.05;
const CHANNEL_MAX: f64 = 255.0;

const NAMED: &[(&str, &str)] = &[
    ("aqua", "#00ffff"),
    ("black", "#000000"),
    ("blue", "#0000ff"),
    ("cyan", "#00ffff"),
    ("fuchsia", "#ff00ff"),
    ("gray", "#808080"),
    ("green", "#008000"),
    ("grey", "#808080"),
    ("lime", "#00ff00"),
    ("magenta", "#ff00ff"),
    ("maroon", "#800000"),
    ("navy", "#000080"),
    ("olive", "#808000"),
    ("orange", "#ffa500"),
    ("purple", "#800080"),
    ("red", "#ff0000"),
    ("silver", "#c0c0c0"),
    ("teal", "#008080"),
    ("transparent", "#00000000"),
    ("white", "#ffffff"),
    ("yellow", "#ffff00"),
];

/// A color in sRGB. Every part goes from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    red: f64,
    green: f64,
    blue: f64,
    alpha: f64,
}

impl Color {
    pub const BLACK: Self = Self::gray(0.0);
    pub const WHITE: Self = Self::gray(1.0);

    pub const fn gray(level: f64) -> Self {
        Self {
            red: level,
            green: level,
            blue: level,
            alpha: 1.0,
        }
    }

    pub fn is_opaque(self) -> bool {
        self.alpha >= 1.0
    }

    /// This color painted on the opaque `behind`.
    pub fn over(self, behind: Self) -> Self {
        let mix = |top: f64, bottom: f64| top * self.alpha + bottom * (1.0 - self.alpha);
        Self {
            red: mix(self.red, behind.red),
            green: mix(self.green, behind.green),
            blue: mix(self.blue, behind.blue),
            alpha: 1.0,
        }
    }

    #[must_use]
    pub fn faded(self, opacity: f64) -> Self {
        Self {
            alpha: self.alpha * opacity,
            ..self
        }
    }

    pub fn luminance(self) -> f64 {
        let linear = |value: f64| {
            if value <= LINEAR_LIMIT {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        RED_WEIGHT * linear(self.red)
            + GREEN_WEIGHT * linear(self.green)
            + BLUE_WEIGHT * linear(self.blue)
    }

    pub fn contrast(self, other: Self) -> f64 {
        let (first, second) = (self.luminance(), other.luminance());
        (first.max(second) + FLARE) / (first.min(second) + FLARE)
    }

    /// Reads a hex color, `rgb()`, `hsl()` or a common color name. `None` for anything else.
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim().to_ascii_lowercase();
        if let Some(digits) = value.strip_prefix('#') {
            return from_hex(digits);
        }
        if let Some((name, arguments)) = value
            .strip_suffix(')')
            .and_then(|value| value.split_once('('))
        {
            return match name {
                "rgb" | "rgba" => from_rgb(arguments),
                "hsl" | "hsla" => from_hsl(arguments),
                _ => None,
            };
        }
        NAMED
            .iter()
            .find(|(name, _)| *name == value)
            .and_then(|(_, hex)| from_hex(hex.strip_prefix('#')?))
    }
}

impl fmt::Display for Color {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let channel = |value: f64| format!("{:02x}", ByteOf(value));
        write!(
            formatter,
            "#{}{}{}",
            channel(self.red),
            channel(self.green),
            channel(self.blue)
        )
    }
}

/// Formats a part from 0 to 1 as a byte without a lossy cast.
struct ByteOf(f64);

impl fmt::LowerHex for ByteOf {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let rounded = (self.0.clamp(0.0, 1.0) * CHANNEL_MAX).round();
        let byte = (0..=u8::MAX)
            .find(|byte| f64::from(*byte) >= rounded)
            .unwrap_or(u8::MAX);
        fmt::LowerHex::fmt(&byte, formatter)
    }
}

fn from_hex(digits: &str) -> Option<Color> {
    let nibbles: Vec<u8> = digits
        .chars()
        .map(|digit| {
            digit
                .to_digit(16)
                .and_then(|digit| u8::try_from(digit).ok())
        })
        .collect::<Option<_>>()?;
    let bytes: Vec<u8> = match nibbles.len() {
        3 | 4 => nibbles.iter().map(|nibble| nibble * 17).collect(),
        6 | 8 => nibbles
            .as_chunks()
            .0
            .iter()
            .map(|[high, low]| high * 16 + low)
            .collect(),
        _ => return None,
    };
    let part = |index: usize| bytes.get(index).map(|byte| f64::from(*byte) / CHANNEL_MAX);
    Some(Color {
        red: part(0)?,
        green: part(1)?,
        blue: part(2)?,
        alpha: part(3).unwrap_or(1.0),
    })
}

/// Splits `1 2 3 / 50%` and `1, 2, 3, 50%` into three parts and the alpha.
fn parts(arguments: &str) -> Option<([&str; 3], f64)> {
    let separators = |character: char| character == ',' || character == '/' || character == ' ';
    let words: Vec<&str> = arguments
        .split(separators)
        .map(str::trim)
        .filter(|word| !word.is_empty())
        .collect();
    match words.as_slice() {
        [first, second, third] => Some(([first, second, third], 1.0)),
        [first, second, third, alpha] => Some(([first, second, third], share(alpha, 1.0)?)),
        _ => None,
    }
}

/// `50%` or a number of `whole`, as a part from 0 to 1.
fn share(word: &str, whole: f64) -> Option<f64> {
    let part = match word.strip_suffix('%') {
        Some(percent) => percent.parse::<f64>().ok()? / 100.0,
        None => word.parse::<f64>().ok()? / whole,
    };
    part.is_finite().then(|| part.clamp(0.0, 1.0))
}

fn from_rgb(arguments: &str) -> Option<Color> {
    let ([red, green, blue], alpha) = parts(arguments)?;
    Some(Color {
        red: share(red, CHANNEL_MAX)?,
        green: share(green, CHANNEL_MAX)?,
        blue: share(blue, CHANNEL_MAX)?,
        alpha,
    })
}

fn from_hsl(arguments: &str) -> Option<Color> {
    let ([hue, saturation, lightness], alpha) = parts(arguments)?;
    let hue: f64 = hue.strip_suffix("deg").unwrap_or(hue).parse().ok()?;
    let (saturation, lightness) = (share(saturation, 100.0)?, share(lightness, 100.0)?);
    let spread = saturation * lightness.min(1.0 - lightness);
    let channel = |offset: f64| {
        let turn = (offset + hue / 30.0).rem_euclid(12.0);
        lightness - spread * (turn - 3.0).min(9.0 - turn).clamp(-1.0, 1.0)
    };
    hue.is_finite().then(|| Color {
        red: channel(0.0),
        green: channel(8.0),
        blue: channel(4.0),
        alpha,
    })
}
