//! Reads the model and event of every trace emission from the tokens of a Rust file.

use proc_macro2::{LexError, TokenStream, TokenTree};

const TRACE_MACRO: &str = "trace_event";
const PROTOCOL_MACRO: &str = "protocol_event";
const RECORD_TYPE: &str = "TraceRecord";
const RECORD_CONSTRUCTOR: &str = "new";
const POSITIONAL_MODEL: usize = 0;
const POSITIONAL_EVENT: usize = 2;

/// A `trace_event!`, `protocol_event!` or `TraceRecord::new` argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Argument {
    /// A string literal, or a string constant of the same file.
    Text(String),
    /// Any other expression, such as a variable or a helper call.
    Dynamic,
}

/// One emission point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Emission {
    pub model: Argument,
    pub event: Argument,
    pub line: usize,
}

/// Every emission in `text`, with string constants of the file resolved.
pub fn read(text: &str) -> Result<Vec<Emission>, LexError> {
    let stream: TokenStream = text.parse()?;
    let mut constants = Vec::new();
    let mut raw = Vec::new();
    visit(stream, &mut constants, &mut raw);
    Ok(raw
        .into_iter()
        .map(|(model, event, line)| Emission {
            model: resolve(&model, &constants),
            event: resolve(&event, &constants),
            line,
        })
        .collect())
}

type RawEmission = (Vec<TokenTree>, Vec<TokenTree>, usize);

fn visit(stream: TokenStream, constants: &mut Vec<(String, String)>, found: &mut Vec<RawEmission>) {
    let tokens: Vec<TokenTree> = stream.into_iter().collect();
    let mut rest = tokens.as_slice();
    while let [first, following @ ..] = rest {
        constants.extend(string_constant(rest));
        found.extend(emission(rest));
        if let TokenTree::Group(group) = first {
            visit(group.stream(), constants, found);
        }
        rest = following;
    }
}

fn emission(tokens: &[TokenTree]) -> Option<RawEmission> {
    match tokens {
        [
            TokenTree::Ident(name),
            bang,
            TokenTree::Group(arguments),
            ..,
        ] if is_punct(bang, '!') => {
            let arguments = split_arguments(arguments.stream());
            let line = name.span().start().line;
            if name == TRACE_MACRO {
                Some((
                    named(&arguments, "model")?,
                    named(&arguments, "event")?,
                    line,
                ))
            } else if name == PROTOCOL_MACRO {
                positional(arguments, line)
            } else {
                None
            }
        }
        [
            TokenTree::Ident(owner),
            first,
            second,
            TokenTree::Ident(constructor),
            TokenTree::Group(arguments),
            ..,
        ] if owner == RECORD_TYPE
            && is_punct(first, ':')
            && is_punct(second, ':')
            && constructor == RECORD_CONSTRUCTOR =>
        {
            positional(
                split_arguments(arguments.stream()),
                owner.span().start().line,
            )
        }
        _ => None,
    }
}

fn positional(mut arguments: Vec<Vec<TokenTree>>, line: usize) -> Option<RawEmission> {
    if arguments.len() <= POSITIONAL_EVENT {
        return None;
    }
    let event = arguments.swap_remove(POSITIONAL_EVENT);
    let model = arguments.swap_remove(POSITIONAL_MODEL);
    Some((model, event, line))
}

/// The tokens after `name:` in a macro's top-level arguments.
fn named(arguments: &[Vec<TokenTree>], name: &str) -> Option<Vec<TokenTree>> {
    arguments
        .iter()
        .find_map(|argument| match argument.as_slice() {
            [TokenTree::Ident(key), colon, value @ ..]
                if key == name
                    && is_punct(colon, ':')
                    && !value.first().is_some_and(|token| is_punct(token, ':')) =>
            {
                Some(value.to_vec())
            }
            _ => None,
        })
}

fn split_arguments(stream: TokenStream) -> Vec<Vec<TokenTree>> {
    let tokens: Vec<TokenTree> = stream.into_iter().collect();
    tokens
        .split(|token| is_punct(token, ','))
        .map(<[TokenTree]>::to_vec)
        .collect()
}

fn resolve(tokens: &[TokenTree], constants: &[(String, String)]) -> Argument {
    match tokens {
        [TokenTree::Literal(literal)] => string_literal(&literal.to_string()),
        [.., TokenTree::Ident(constant)] if tokens.iter().all(is_path_token) => constants
            .iter()
            .find(|(name, _)| constant == name)
            .map(|(_, value)| value.clone()),
        _ => None,
    }
    .map_or(Argument::Dynamic, Argument::Text)
}

/// `const NAME: &str = "value";`, also as a `static`.
fn string_constant(tokens: &[TokenTree]) -> Option<(String, String)> {
    let [keyword, TokenTree::Ident(name), colon, declaration @ ..] = tokens else {
        return None;
    };
    let is_declaration =
        matches!(keyword, TokenTree::Ident(word) if word == "const" || word == "static");
    if !is_declaration || !is_punct(colon, ':') {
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

fn string_literal(literal: &str) -> Option<String> {
    let quoted = literal.strip_prefix('r').unwrap_or(literal);
    quoted
        .trim_matches('#')
        .strip_prefix('"')?
        .strip_suffix('"')
        .map(str::to_owned)
}

fn is_path_token(token: &TokenTree) -> bool {
    matches!(token, TokenTree::Ident(_)) || is_punct(token, ':')
}

fn is_punct(token: &TokenTree, character: char) -> bool {
    matches!(token, TokenTree::Punct(punct) if punct.as_char() == character)
}

#[cfg(test)]
mod tests {
    use super::{Argument, Emission, read};

    fn text(value: &str) -> Argument {
        Argument::Text(value.to_owned())
    }

    #[test]
    fn the_event_argument_of_each_emission_form_is_read() {
        let source = r#"
const MODEL: &str = "JobLease";
async fn emit(sink: &S, event: &str) {
    trace_event!(sink, seq: 1, model: MODEL, node: "w", event: "Claim", args: {}, state: {});
    protocol_event!(MODEL, "api", "Enqueue", { attempt: 1 });
    let record = TraceRecord::new(MODEL, worker, event).arg("job", "Sweep");
    // trace_event!(sink, model: "Other", node: "n", event: "Commented", args: {}, state: {});
}
"#;
        let emissions = read(source).unwrap_or_default();
        assert_eq!(
            emissions,
            vec![
                Emission {
                    model: text("JobLease"),
                    event: text("Claim"),
                    line: 4
                },
                Emission {
                    model: text("JobLease"),
                    event: text("Enqueue"),
                    line: 5
                },
                Emission {
                    model: text("JobLease"),
                    event: Argument::Dynamic,
                    line: 6
                },
            ]
        );
    }

    #[test]
    fn a_string_that_is_not_the_event_argument_is_no_event() {
        let source = r#"fn f() { trace_event!(sink, model: "M", node: "Claim", event: step(), args: { e: "Claim" }, state: {}); }"#;
        let emissions = read(source).unwrap_or_default();
        assert_eq!(
            emissions,
            vec![Emission {
                model: text("M"),
                event: Argument::Dynamic,
                line: 1
            }]
        );
    }
}
