//! Turns a pretty `Debug` text into one `path = value` line per setting.
//!
//! `Debug` is the only form in which every secret type redacts itself. Secrets do not implement
//! `Serialize`.

use std::fmt;

enum Frame {
    Named(String),
    Transparent(String),
    Indexed(String, usize),
}

pub(super) fn settings_lines(value: &impl fmt::Debug) -> Vec<String> {
    let mut frames: Vec<Frame> = Vec::new();
    let mut lines = Vec::new();
    for line in format!("{value:#?}").lines() {
        let line = line.trim();
        let line = line.strip_suffix(',').unwrap_or(line);
        if matches!(line, "}" | ")" | "]") {
            frames.pop();
            continue;
        }
        let (path, value) = match frames.last_mut() {
            Some(frame) => frame.locate(line),
            None => (String::new(), line),
        };
        if let Some(name) = value.strip_suffix('{') {
            if !path.is_empty() && !name.is_empty() {
                lines.push(format!("{path} = {}", name.trim_end()));
            }
            frames.push(Frame::Named(path));
        } else if value.ends_with('(') {
            frames.push(Frame::Transparent(path));
        } else if value == "[" {
            frames.push(Frame::Indexed(path, 0));
        } else {
            lines.push(format!("{path} = {value}"));
        }
    }
    lines
}

impl Frame {
    /// Splits a line inside this frame into the path of its setting and the value.
    fn locate<'a>(&mut self, line: &'a str) -> (String, &'a str) {
        match self {
            Self::Transparent(path) => (path.clone(), line),
            Self::Indexed(path, next) => {
                let path = format!("{path}[{next}]");
                *next += 1;
                (path, line)
            }
            Self::Named(path) => {
                let separator = if line.starts_with('"') { "\": " } else { ": " };
                let Some((key, value)) = line.split_once(separator) else {
                    return (path.clone(), line);
                };
                let key = key.trim_start_matches('"');
                if path.is_empty() {
                    (key.to_owned(), value)
                } else {
                    (format!("{path}.{key}"), value)
                }
            }
        }
    }
}
