//! Reads the rules of a stylesheet.

/// One stylesheet. `path` is `None` for the rules Keycloak brings.
#[derive(Debug, Clone, Default)]
pub struct Stylesheet {
    pub path: Option<String>,
    pub rules: Vec<CssRule>,
    /// Parts that could hold colors and that the check does not read, with their line.
    pub unread: Vec<(usize, String)>,
}

#[derive(Debug, Clone)]
pub struct CssRule {
    /// The conditions of the enclosing `@media` blocks.
    pub media: Vec<String>,
    pub selectors: Vec<String>,
    pub declarations: Vec<Declaration>,
}

#[derive(Debug, Clone)]
pub struct Declaration {
    pub property: String,
    pub value: String,
    pub important: bool,
    pub line: usize,
}

const WITHOUT_PAGE_RULES: &[&str] = &[
    "@charset",
    "@counter-style",
    "@font-face",
    "@font-feature-values",
    "@keyframes",
    "@-webkit-keyframes",
    "@page",
    "@property",
];

impl Stylesheet {
    pub fn parse(path: Option<String>, source: &str) -> Self {
        let source = without_comments(source);
        let mut sheet = Self {
            path,
            ..Self::default()
        };
        Reader {
            source: &source,
            sheet: &mut sheet,
        }
        .rules(&source, &[]);
        sheet
    }
}

struct Reader<'a> {
    source: &'a str,
    sheet: &'a mut Stylesheet,
}

impl Reader<'_> {
    fn rules(&mut self, block: &str, media: &[String]) {
        let mut rest = block;
        loop {
            let (prelude, stop, after) = until(rest, &['{', ';']);
            let line = self.line_of(prelude.trim_start(), rest);
            let prelude = prelude.trim();
            match stop {
                None => {
                    if !prelude.is_empty() {
                        self.unread(line, prelude);
                    }
                    return;
                }
                Some('{') => {
                    let (body, after) = body(after);
                    self.block(prelude, body, media, line);
                    rest = after;
                }
                Some(_) => {
                    if !prelude.is_empty() && !has_no_page_rules(prelude) {
                        self.unread(line, prelude);
                    }
                    rest = after;
                }
            }
        }
    }

    fn block(&mut self, prelude: &str, body: &str, media: &[String], line: usize) {
        if !prelude.starts_with('@') {
            let declarations = self.declarations(body);
            self.sheet.rules.push(CssRule {
                media: media.to_vec(),
                selectors: split(prelude, ',').into_iter().map(str::to_owned).collect(),
                declarations,
            });
        } else if let Some(condition) = prelude.strip_prefix("@media") {
            let mut inner = media.to_vec();
            inner.push(condition.trim().to_owned());
            self.rules(body, &inner);
        } else if !has_no_page_rules(prelude) {
            self.unread(line, prelude);
        }
    }

    fn declarations(&mut self, body: &str) -> Vec<Declaration> {
        let mut found = Vec::new();
        let mut rest = body;
        while !rest.trim().is_empty() {
            let (text, stop, after) = until(rest, &['{', ';']);
            let line = self.line_of(text.trim_start(), rest);
            rest = after;
            if stop == Some('{') {
                self.unread(line, text.trim());
                rest = self::body(after).1;
            } else if let Some((property, value)) = text.split_once(':') {
                found.push(declaration(property.trim(), value.trim(), line));
            }
        }
        found
    }

    fn unread(&mut self, line: usize, what: &str) {
        let shown = what.split_whitespace().collect::<Vec<_>>().join(" ");
        self.sheet.unread.push((line, shown));
    }

    /// The line of `part`, or of `fallback` when `part` is empty. Both are slices of the source.
    fn line_of(&self, part: &str, fallback: &str) -> usize {
        let part = if part.is_empty() { fallback } else { part };
        let offset = part
            .as_ptr()
            .addr()
            .saturating_sub(self.source.as_ptr().addr());
        self.source
            .bytes()
            .take(offset)
            .filter(|byte| *byte == b'\n')
            .count()
            .saturating_add(1)
    }
}

fn has_no_page_rules(prelude: &str) -> bool {
    let name = prelude.split_whitespace().next().unwrap_or_default();
    WITHOUT_PAGE_RULES.contains(&name)
}

fn declaration(property: &str, value: &str, line: usize) -> Declaration {
    let property = if property.starts_with("--") {
        property.to_owned()
    } else {
        property.to_ascii_lowercase()
    };
    let bare = value
        .strip_suffix("important")
        .and_then(|value| value.trim_end().strip_suffix('!'));
    Declaration {
        property,
        value: bare.unwrap_or(value).trim().to_owned(),
        important: bare.is_some(),
        line,
    }
}

/// Follows quotes and brackets through CSS text.
#[derive(Default)]
struct Nesting {
    depth: usize,
    quote: Option<char>,
    escaped: bool,
}

impl Nesting {
    /// Takes the next character and says whether it stands outside of quotes and brackets.
    fn is_outside(&mut self, character: char) -> bool {
        if self.escaped {
            self.escaped = false;
            return false;
        }
        if character == '\\' {
            self.escaped = true;
            return false;
        }
        if let Some(quote) = self.quote {
            if character == quote {
                self.quote = None;
            }
            return false;
        }
        match character {
            '"' | '\'' => {
                self.quote = Some(character);
                false
            }
            '(' | '[' => {
                self.depth = self.depth.saturating_add(1);
                false
            }
            ')' | ']' => {
                self.depth = self.depth.saturating_sub(1);
                false
            }
            _ => self.depth == 0,
        }
    }
}

/// The text before the first of `stops` outside of quotes and brackets, that stop and the rest.
fn until<'a>(text: &'a str, stops: &[char]) -> (&'a str, Option<char>, &'a str) {
    let mut nesting = Nesting::default();
    let found = text
        .char_indices()
        .find(|(_, character)| nesting.is_outside(*character) && stops.contains(character));
    match found {
        Some((at, stop)) => {
            let (before, after) = text.split_at(at);
            (
                before,
                Some(stop),
                after.strip_prefix(stop).unwrap_or(after),
            )
        }
        None => (text, None, ""),
    }
}

/// Splits the text after `{` into the body of the block and the rest behind its `}`.
fn body(text: &str) -> (&str, &str) {
    let mut nesting = Nesting::default();
    let mut open = 1_usize;
    for (at, character) in text.char_indices() {
        if !nesting.is_outside(character) {
            continue;
        }
        match character {
            '{' => open = open.saturating_add(1),
            '}' => open = open.saturating_sub(1),
            _ => {}
        }
        if open == 0 {
            let (body, after) = text.split_at(at);
            return (body, after.strip_prefix('}').unwrap_or(after));
        }
    }
    (text, "")
}

/// Splits at `separator` outside of quotes and brackets and drops empty parts. A space also
/// splits at other white space.
pub fn split(text: &str, separator: char) -> Vec<&str> {
    let mut nesting = Nesting::default();
    let is_separator =
        |character: char| character == separator || (separator == ' ' && character.is_whitespace());
    text.split(|character: char| nesting.is_outside(character) && is_separator(character))
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect()
}

/// Splits `name(arguments) rest` at the bracket that closes the arguments. `text` starts behind
/// the opening bracket.
pub fn arguments(text: &str) -> Option<(&str, &str)> {
    let mut nesting = Nesting::default();
    let (end, _) = text.char_indices().find(|(_, character)| {
        let is_open = nesting.depth == 0 && nesting.quote.is_none() && !nesting.escaped;
        nesting.is_outside(*character);
        is_open && *character == ')'
    })?;
    let (inside, after) = text.split_at(end);
    Some((inside, after.strip_prefix(')')?))
}

/// Replaces comments with spaces, so that every line keeps its number.
fn without_comments(source: &str) -> String {
    let mut found = String::with_capacity(source.len());
    let mut nesting = Nesting::default();
    let mut rest = source;
    while let Some(character) = rest.chars().next() {
        if nesting.quote.is_none()
            && let Some(comment) = rest.strip_prefix("/*")
        {
            let (inside, after) = comment.split_once("*/").unwrap_or((comment, ""));
            found.push(' ');
            found.extend(inside.chars().filter(|character| *character == '\n'));
            rest = after;
            continue;
        }
        nesting.is_outside(character);
        found.push(character);
        rest = rest.strip_prefix(character).unwrap_or_default();
    }
    found
}
