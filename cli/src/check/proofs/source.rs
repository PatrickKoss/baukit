use std::ops::Range;

use anyhow::Result;
use regex::Regex;

const LEXEME: &str = r#"(?s)(?P<line>//[^\n]*)|(?P<block>/\*)|(?P<raw>\b(?:b|c)?r(?P<hashes>#*)")|(?P<string>"(?:\\.|[^"\\])*")|(?P<char>'(?:\\(?:u\{[^}]*\}|x..|.)|[^\\'\n])')"#;
const CONTAINER: &str = r"(?m)^[ \t]*(?:pub(?:\([^)]*\))?\s+)?(?:unsafe\s+)?(?P<kind>impl|trait|mod)\b(?P<head>[^{;]*)\{";

/// Splits Rust source into code, literals and comments. `scripts/proof_headers.py` does the same.
pub struct Scanner {
    lexeme: Regex,
    block_edge: Regex,
    function: Regex,
    container: Regex,
    where_clause: Regex,
    generics: Regex,
    for_keyword: Regex,
}

/// `text` has comments blanked, `code` string and char literals too. Offsets match `raw`.
pub struct Source {
    pub raw: String,
    pub text: String,
    pub code: String,
    pub functions: Vec<Function>,
    pub containers: Vec<Container>,
}

pub struct Function {
    pub name: String,
    pub span: Range<usize>,
    pub body: usize,
}

pub struct Container {
    pub name: String,
    pub body: Range<usize>,
}

impl Scanner {
    pub fn new() -> Result<Self> {
        Ok(Self {
            lexeme: Regex::new(LEXEME)?,
            block_edge: Regex::new(r"/\*|\*/")?,
            function: Regex::new(r"\bfn\s+(?P<name>\w+)")?,
            container: Regex::new(CONTAINER)?,
            where_clause: Regex::new(r"\bwhere\b")?,
            generics: Regex::new(r"<[^<>]*>")?,
            for_keyword: Regex::new(r"\bfor\b")?,
        })
    }

    pub fn scan(&self, raw: String) -> Source {
        let mut text = String::with_capacity(raw.len());
        let mut code = String::with_capacity(raw.len());
        let mut cursor = 0;
        while let Some(found) = self.lexeme.captures_at(&raw, cursor) {
            let Some(token) = found.get(0) else { break };
            let is_comment = found.name("line").is_some() || found.name("block").is_some();
            let end = if found.name("block").is_some() {
                self.block_comment_end(&raw, token.start())
            } else if let Some(hashes) = found.name("hashes") {
                raw_string_end(&raw, token.end(), hashes.as_str())
            } else {
                token.end()
            };
            let plain = slice(&raw, cursor..token.start());
            let piece = slice(&raw, token.start()..end);
            text.push_str(plain);
            code.push_str(plain);
            blank_into(&mut code, piece);
            if is_comment {
                blank_into(&mut text, piece);
            } else {
                text.push_str(piece);
            }
            cursor = end;
        }
        let rest = slice(&raw, cursor..raw.len());
        text.push_str(rest);
        code.push_str(rest);
        let functions = self.functions(&code);
        let containers = self.containers(&code);
        Source {
            raw,
            text,
            code,
            functions,
            containers,
        }
    }

    fn block_comment_end(&self, raw: &str, start: usize) -> usize {
        let mut depth = 0_usize;
        for edge in self.block_edge.find_iter(slice(raw, start..raw.len())) {
            depth = if edge.as_str() == "/*" {
                depth + 1
            } else {
                depth.saturating_sub(1)
            };
            if depth == 0 {
                return start + edge.end();
            }
        }
        raw.len()
    }

    fn functions(&self, code: &str) -> Vec<Function> {
        self.function
            .captures_iter(code)
            .filter_map(|found| {
                let start = found.get(0)?.start();
                let body = body_start(code, start)?;
                Some(Function {
                    name: found.name("name")?.as_str().to_owned(),
                    span: start..closing_brace(code, body),
                    body,
                })
            })
            .collect()
    }

    fn containers(&self, code: &str) -> Vec<Container> {
        self.container
            .captures_iter(code)
            .filter_map(|found| {
                let start = found.get(0)?.end();
                let end = closing_brace(code, start.checked_sub(1)?).checked_sub(1)?;
                Some(Container {
                    name: self
                        .container_name(found.name("kind")?.as_str(), found.name("head")?.as_str()),
                    body: start..end,
                })
            })
            .collect()
    }

    /// `impl<T> Trait for path::Type<T> where ..` has the name `Type`.
    fn container_name(&self, kind: &str, head: &str) -> String {
        let head = self.where_clause.split(head).next().unwrap_or(head);
        let mut head = head.replace("->", "");
        loop {
            let flat = self.generics.replace_all(&head, "").into_owned();
            if flat == head {
                break;
            }
            head = flat;
        }
        if kind == "impl" {
            let implementor = self.for_keyword.split(&head).last().unwrap_or(&head).trim();
            return last_segment(implementor).to_owned();
        }
        head.split(':').next().unwrap_or(&head).trim().to_owned()
    }
}

impl Source {
    /// Functions called `name` directly in `range`, not in a nested module or function.
    pub fn functions_in(&self, name: &str, range: &Range<usize>) -> Vec<&Function> {
        self.functions
            .iter()
            .filter(|function| function.name == name && range.contains(&function.span.start))
            .filter(|function| {
                let between = slice(&self.code, range.start..function.span.start);
                between.matches('{').count() == between.matches('}').count()
            })
            .collect()
    }

    pub fn container_functions(&self, container: &str, name: &str) -> Vec<&Function> {
        self.containers
            .iter()
            .filter(|found| found.name == container)
            .flat_map(|found| self.functions_in(name, &found.body))
            .collect()
    }

    /// The bodies of the braces around `offset`, the innermost first, then the whole file.
    pub fn scopes(&self, offset: usize) -> Vec<Range<usize>> {
        let mut open = Vec::new();
        for (index, byte) in slice(&self.code, 0..offset).bytes().enumerate() {
            match byte {
                b'{' => open.push(index),
                b'}' => {
                    open.pop();
                }
                _ => {}
            }
        }
        open.into_iter()
            .rev()
            .map(|start| start + 1..closing_brace(&self.code, start))
            .chain(std::iter::once(0..self.code.len()))
            .collect()
    }

    /// The scopes around `offset` that are modules, the innermost first.
    pub fn module_scopes(&self, offset: usize) -> Vec<Range<usize>> {
        let mut scopes = self.scopes(offset);
        scopes.retain(|scope| {
            *scope == (0..self.code.len())
                || self
                    .containers
                    .iter()
                    .any(|container| container.body.start == scope.start)
        });
        scopes
    }
}

pub fn slice(text: &str, range: Range<usize>) -> &str {
    text.get(range).unwrap_or("")
}

pub fn last_segment(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

fn raw_string_end(raw: &str, body: usize, hashes: &str) -> usize {
    let close = format!("\"{hashes}");
    slice(raw, body..raw.len())
        .find(&close)
        .map_or(raw.len(), |end| body + end + close.len())
}

fn blank_into(target: &mut String, piece: &str) {
    target.extend(
        piece
            .bytes()
            .map(|byte| if byte == b'\n' { '\n' } else { ' ' }),
    );
}

fn closing_brace(code: &str, opening: usize) -> usize {
    let mut depth = 0_usize;
    for (index, byte) in slice(code, opening..code.len()).bytes().enumerate() {
        match byte {
            b'{' => depth += 1,
            b'}' => depth = depth.saturating_sub(1),
            _ => continue,
        }
        if depth == 0 {
            return opening + index + 1;
        }
    }
    code.len()
}

/// The opening brace of the function at `start`, or `None` for a declaration without a body.
fn body_start(code: &str, start: usize) -> Option<usize> {
    let mut depth = 0_i32;
    for (index, byte) in slice(code, start..code.len()).bytes().enumerate() {
        match byte {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b'{' if depth == 0 => return Some(start + index),
            b';' if depth == 0 => return None,
            _ => {}
        }
    }
    None
}
