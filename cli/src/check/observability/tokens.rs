//! Reads metric macro calls and string constants from the tokens of a Rust file.

use proc_macro2::{Delimiter, Group, LexError, TokenStream, TokenTree};

use super::sources::MetricKind;

const DESCRIBE_PREFIX: &str = "describe_";
const MACRO_OPTIONS: &[&str] = &["target", "level"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetricName {
    Literal(String),
    /// The last segment of a constant's path.
    Constant(String),
    /// Any other expression.
    Dynamic(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricCall {
    pub kind: MetricKind,
    pub name: MetricName,
    pub line: usize,
}

/// What a file's production code holds.
#[derive(Debug, Default)]
pub struct SourceTokens {
    pub calls: Vec<MetricCall>,
    /// `(name, value)` of every string `const` and `static`.
    pub constants: Vec<(String, String)>,
}

/// Reads `text`, leaving out comments, string contents and `#[cfg(test)]` items.
pub fn read(text: &str) -> Result<SourceTokens, LexError> {
    let mut source = SourceTokens::default();
    visit(text.parse()?, &mut source);
    Ok(source)
}

fn visit(stream: TokenStream, source: &mut SourceTokens) {
    let tokens: Vec<TokenTree> = stream.into_iter().collect();
    let mut rest = tokens.as_slice();
    while let [first, following @ ..] = rest {
        if is_test_attribute(rest) {
            rest = after_item(following);
            continue;
        }
        source.calls.extend(metric_call(rest));
        source.constants.extend(string_constant(rest));
        if let TokenTree::Group(group) = first {
            visit(group.stream(), source);
        }
        rest = following;
    }
}

fn is_test_attribute(tokens: &[TokenTree]) -> bool {
    let [hash, TokenTree::Group(attribute), ..] = tokens else {
        return false;
    };
    let attribute: Vec<TokenTree> = attribute.stream().into_iter().collect();
    let [name, TokenTree::Group(condition)] = attribute.as_slice() else {
        return false;
    };
    is_punct(hash, '#') && is_ident(name, "cfg") && requires_test(condition)
}

/// Whether a `cfg` condition is `test` or `all(..)` over it.
fn requires_test(condition: &Group) -> bool {
    let tokens: Vec<TokenTree> = condition.stream().into_iter().collect();
    match tokens.as_slice() {
        [all, TokenTree::Group(conditions)] if is_ident(all, "all") => conditions
            .stream()
            .into_iter()
            .any(|token| is_ident(&token, "test")),
        [test] => is_ident(test, "test"),
        _ => false,
    }
}

/// The tokens after the item that starts here, which ends at its `;` or its body.
fn after_item(mut tokens: &[TokenTree]) -> &[TokenTree] {
    while let [first, following @ ..] = tokens {
        tokens = following;
        let is_body =
            matches!(first, TokenTree::Group(group) if group.delimiter() == Delimiter::Brace);
        if is_body || is_punct(first, ';') {
            break;
        }
    }
    tokens
}

fn metric_call(tokens: &[TokenTree]) -> Option<MetricCall> {
    let [
        TokenTree::Ident(name),
        bang,
        TokenTree::Group(arguments),
        ..,
    ] = tokens
    else {
        return None;
    };
    if !is_punct(bang, '!') {
        return None;
    }
    let macro_name = name.to_string();
    let kind = match macro_name
        .strip_prefix(DESCRIBE_PREFIX)
        .unwrap_or(&macro_name)
    {
        "counter" => MetricKind::Counter,
        "gauge" => MetricKind::Gauge,
        "histogram" => MetricKind::Histogram,
        _ => return None,
    };
    Some(MetricCall {
        kind,
        name: metric_name(arguments.stream()),
        line: name.span().start().line,
    })
}

fn metric_name(arguments: TokenStream) -> MetricName {
    let tokens: Vec<TokenTree> = arguments.into_iter().collect();
    let argument = tokens
        .split(|token| is_punct(token, ','))
        .find(|argument| !is_macro_option(argument))
        .unwrap_or_default();
    match argument {
        [TokenTree::Literal(literal)] => {
            string_literal(&literal.to_string()).map(MetricName::Literal)
        }
        [.., TokenTree::Ident(constant)] if argument.iter().all(is_path_token) => {
            Some(MetricName::Constant(constant.to_string()))
        }
        _ => None,
    }
    .unwrap_or_else(|| {
        MetricName::Dynamic(
            argument
                .iter()
                .cloned()
                .collect::<TokenStream>()
                .to_string(),
        )
    })
}

/// `target: ..` and `level: ..` come before the metric name.
fn is_macro_option(argument: &[TokenTree]) -> bool {
    matches!(argument, [TokenTree::Ident(option), colon, value, ..]
        if MACRO_OPTIONS.iter().any(|known| option == known)
            && is_punct(colon, ':')
            && !is_punct(value, ':'))
}

fn is_path_token(token: &TokenTree) -> bool {
    matches!(token, TokenTree::Ident(_)) || is_punct(token, ':')
}

/// `const NAME: &str = "value";`, also as a `static` and with a lifetime.
fn string_constant(tokens: &[TokenTree]) -> Option<(String, String)> {
    let [keyword, TokenTree::Ident(name), colon, declaration @ ..] = tokens else {
        return None;
    };
    if !(is_ident(keyword, "const") || is_ident(keyword, "static")) || !is_punct(colon, ':') {
        return None;
    }
    let declaration = declaration.split(|token| is_punct(token, ';')).next()?;
    let [.., equals, TokenTree::Literal(value)] = declaration else {
        return None;
    };
    if !is_punct(equals, '=') {
        return None;
    }
    Some((name.to_string(), string_literal(&value.to_string())?))
}

/// The text of a plain or raw string literal without escapes.
fn string_literal(literal: &str) -> Option<String> {
    let quoted = literal.strip_prefix('r').unwrap_or(literal);
    quoted
        .trim_matches('#')
        .strip_prefix('"')?
        .strip_suffix('"')
        .map(str::to_owned)
}

fn is_punct(token: &TokenTree, character: char) -> bool {
    matches!(token, TokenTree::Punct(punct) if punct.as_char() == character)
}

fn is_ident(token: &TokenTree, name: &str) -> bool {
    matches!(token, TokenTree::Ident(ident) if ident == name)
}
