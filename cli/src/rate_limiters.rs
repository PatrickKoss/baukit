//! Which routers a `.merge(..)` puts behind the rate limiter, shared by `baukit doctor` and
//! `baukit check`. All code here is free of whitespace, comments and string contents.

use crate::rust_paths::Imports;

const LIMITING_FUNCTIONS: [&str; 2] = ["rate_limited", "protect_routes"];
const LIMITING_PATHS: [&str; 2] = [
    "baukit_ratelimit::layers",
    "baukit_push::push_sign_off_router",
];
/// Methods of a router that add no route.
const ROUTELESS_METHODS: [&str; 3] = [".layer(", ".route_layer(", ".with_state("];
const FUNCTION_QUALIFIERS: [&str; 3] = ["pub", "async", "const"];

/// The functions of one file whose result is a rate-limited router.
pub(crate) struct Limiters<'a> {
    imports: &'a Imports,
    helpers: Vec<Helper>,
}

/// A function whose tail expression limits the routers in the parameters at `routers`.
struct Helper {
    name: String,
    routers: Vec<usize>,
}

impl<'a> Limiters<'a> {
    pub(crate) fn of_file(code: &str, imports: &'a Imports) -> Self {
        let mut limiters = Self {
            imports,
            helpers: Vec::new(),
        };
        limiters.helpers = functions(code)
            .filter_map(|(name, parameters, body)| limiters.helper(name, parameters, body))
            .collect();
        limiters
    }

    /// The routers that `argument` of a `.merge(..)` puts behind the limiter, outermost first. `None`
    /// when `argument` is no single call to a limiter, so that a route may lie outside of it.
    ///
    /// A limiter is `rate_limited` or `protect_routes` under any path or `use` rename,
    /// `baukit_ratelimit::layers`, `baukit_push::push_sign_off_router`, which brings its own limiter,
    /// or a function of the same file whose tail expression is one of those calls.
    pub(crate) fn limited<'b>(&self, argument: &'b str) -> Option<Vec<&'b str>> {
        let argument = argument.strip_suffix(',').unwrap_or(argument);
        let (path, arguments) = whole_call(without_layers(argument))?;
        let mut routers = Vec::new();
        if self.is_limiter(path) {
            passed_routers(top_level_items(arguments).next()?, &mut routers);
            return Some(routers);
        }
        let helper = self.helpers.iter().find(|helper| helper.name == path)?;
        for (index, item) in top_level_items(arguments).enumerate() {
            if helper.routers.contains(&index) {
                passed_routers(item, &mut routers);
            }
        }
        Some(routers)
    }

    fn is_limiter(&self, path: &str) -> bool {
        let path = self.imports.expand(path);
        path.last()
            .is_some_and(|function| LIMITING_FUNCTIONS.contains(&function.as_str()))
            || LIMITING_PATHS.contains(&path.join("::").as_str())
    }

    fn helper(&self, name: &str, parameters: &str, body: &str) -> Option<Helper> {
        let tail = top_level_tail(body)?;
        let inner = tail
            .strip_prefix("Ok(")
            .and_then(|rest| rest.strip_suffix(')'))
            .unwrap_or(tail);
        let limited = self.limited(inner)?;
        let routers = top_level_items(parameters)
            .enumerate()
            .filter(|(_, parameter)| {
                parameter.split_once(':').is_some_and(|(binding, _)| {
                    limited.contains(&binding)
                        || binding
                            .strip_prefix("mut")
                            .is_some_and(|binding| limited.contains(&binding))
                })
            })
            .map(|(index, _)| index)
            .collect();
        Some(Helper {
            name: name.to_owned(),
            routers,
        })
    }
}

/// Collects `expression`, and the values it passes by move when it is a call: `guard(mcp)` yields
/// `guard(mcp)` and `mcp`.
fn passed_routers<'a>(expression: &'a str, routers: &mut Vec<&'a str>) {
    let router = without_layers(expression);
    if router.is_empty() || router.starts_with('&') {
        return;
    }
    routers.push(router);
    if let Some((_, arguments)) = whole_call(router) {
        for item in top_level_items(arguments) {
            passed_routers(item, routers);
        }
    }
}

/// Path and arguments of `expression` when it is one call, awaited or tried at most.
fn whole_call(expression: &str) -> Option<(&str, &str)> {
    let length = expression.find(|c: char| !(is_name(c) || c == ':'))?;
    let (path, call) = expression.split_at_checked(length)?;
    let call = call.strip_prefix('(')?;
    let (arguments, rest) = call.split_at_checked(closing(call, '(', ')')?)?;
    let suffix = rest.strip_prefix(')')?;
    let suffix = suffix.strip_prefix(".await").unwrap_or(suffix);
    (!path.is_empty() && matches!(suffix, "" | "?")).then_some((path, arguments))
}

/// `expression` without the method calls at its end that add no route.
fn without_layers(expression: &str) -> &str {
    let mut depth = 0_usize;
    for (offset, character) in expression.char_indices() {
        match character {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            '.' if depth == 0 => {
                if let Some((router, chain)) = expression.split_at_checked(offset)
                    && adds_no_route(chain)
                {
                    return router;
                }
            }
            _ => {}
        }
    }
    expression
}

fn adds_no_route(chain: &str) -> bool {
    let after = ROUTELESS_METHODS.iter().find_map(|method| {
        let call = chain.strip_prefix(method)?;
        call.get(closing(call, '(', ')')? + 1..)
    });
    after.is_some_and(|rest| rest.is_empty() || adds_no_route(rest))
}

/// Name, parameters and body of each function in `code`.
fn functions(code: &str) -> impl Iterator<Item = (&str, &str, &str)> {
    code.match_indices("fn").filter_map(|(index, keyword)| {
        let before = code.get(..index)?;
        if before.ends_with(is_name)
            && !FUNCTION_QUALIFIERS
                .iter()
                .any(|qualifier| before.ends_with(qualifier))
        {
            return None;
        }
        let item = code.get(index + keyword.len()..)?;
        let (name, signature) = item.split_at_checked(item.find(|c: char| !is_name(c))?)?;
        let signature = without_generics(signature)?.strip_prefix('(')?;
        let (parameters, rest) = signature.split_at_checked(closing(signature, '(', ')')?)?;
        let (_, body) = rest.split_once('{')?;
        let body = body.get(..closing(body, '{', '}')?)?;
        (!name.is_empty()).then_some((name, parameters, body))
    })
}

fn without_generics(signature: &str) -> Option<&str> {
    if !signature.starts_with('<') {
        return Some(signature);
    }
    let mut depth = 0_usize;
    let mut previous = ' ';
    let end = signature.find(|character| {
        match character {
            '<' => depth += 1,
            '>' if previous != '-' => depth = depth.saturating_sub(1),
            _ => {}
        }
        previous = character;
        depth == 0
    })?;
    signature.get(end + 1..)
}

fn is_name(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '_'
}

/// The parts of `list` between its commas. A comma inside brackets or generic arguments splits
/// nothing.
fn top_level_items(list: &str) -> impl Iterator<Item = &str> {
    let mut depth = 0_usize;
    let mut previous = ' ';
    list.split(move |character| {
        match character {
            '(' | '[' | '{' | '<' => depth += 1,
            '>' if matches!(previous, '-' | '=') => {}
            ')' | ']' | '}' | '>' => depth = depth.saturating_sub(1),
            _ => {}
        }
        previous = character;
        depth == 0 && character == ','
    })
}

fn top_level_tail(body: &str) -> Option<&str> {
    let mut depth = 0_usize;
    let mut start = 0;
    for (offset, character) in body.char_indices() {
        match character {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ';' if depth == 0 => start = offset + 1,
            _ => {}
        }
    }
    body.get(start..).filter(|tail| !tail.is_empty())
}

/// Offset of the bracket that closes the one opened just before `code`.
fn closing(code: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 1_usize;
    code.char_indices().find_map(|(offset, character)| {
        if character == open {
            depth += 1;
        } else if character == close {
            depth -= 1;
        }
        (depth == 0).then_some(offset)
    })
}

/// Merge arguments that both commands read alike, for their tests.
#[cfg(test)]
pub(crate) mod forms {
    /// Functions of the file that holds the merges.
    pub(crate) const HELPERS: &str = "
fn limited(limits: Map<Scope, Limits>, router: Router) -> Router { rate_limited(router, limits) }
pub fn tried(mut router: Router) -> Result<Router> { let l = limits()?; Ok(rate_limited(guard(router), l)?) }
fn passthrough(router: Router) -> Router { router }
fn partial(router: Router) -> Router { rate_limited(other, l).nest(path, router) }
";
    /// Each puts `mcp` behind the limiter.
    pub(crate) const LIMITED: [&str; 14] = [
        "rate_limited(mcp, limits)",
        "rate_limited(\n    mcp,\n    limits,\n)",
        "protect_routes(mcp, late, auth, limits)?",
        "\n    protect_routes(mcp, late, auth, limits)?,\n",
        "crate::rate_limits::rate_limited(mcp, limits)",
        "baukit_ratelimit::layers(mcp, store, options)",
        "rate_limited(guard(mcp), limits)",
        "rate_limited(outer(state, inner(mcp)?).await?, limits)",
        "rate_limited(mcp.layer(cors()).route_layer(auth), limits)",
        "rate_limited(guard(mcp.layer(cors())), limits)",
        "rate_limited(mcp, limits).layer(cors())",
        "rate_limited(other.merge(mcp), limits)",
        "limited(limits, mcp)",
        "tried(mcp)?",
    ];
    /// Each may leave a route outside the limiter.
    pub(crate) const UNLIMITED: [&str; 9] = [
        "guard(mcp)",
        "mcp.layer(cors())",
        "guard(rate_limited(mcp, limits))",
        "rate_limited(other, limits).nest(path, mcp)",
        "passthrough(mcp)",
        "partial(mcp)",
        "other::limited(limits, mcp)",
        "baukit_http::layers(mcp, options)",
        "rate_limited::other(mcp, limits)",
    ];
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compact(code: &str) -> String {
        code.split_whitespace().collect()
    }

    #[test]
    fn helpers_know_which_parameter_they_limit() {
        let imports = Imports::default();
        let code = [
            "fn limited(limits: Map<Scope, Limits>, router: Router) -> Router { rate_limited(router, limits) }",
            "pub(crate) async fn tried<F: Fn(u8) -> u8>(f: F, r: Router) -> Result<Router> { let x = 1; Ok(protect_routes(r, x)?) }",
            "fn discarded(router: Router) -> Router { rate_limited(router.clone(), late); router }",
        ]
        .join("\n");
        let limiters = Limiters::of_file(&compact(&code), &imports);
        let found = limiters
            .helpers
            .iter()
            .map(|helper| (helper.name.as_str(), helper.routers.as_slice()))
            .collect::<Vec<_>>();
        assert_eq!(found, [("limited", [1].as_slice()), ("tried", &[1])]);
    }

    #[test]
    fn a_route_added_after_the_limiter_is_outside_of_it() {
        let imports = Imports::default();
        let limiters = Limiters::of_file("", &imports);
        assert_eq!(limiters.limited("rate_limited(a,l)"), Some(vec!["a"]));
        assert_eq!(
            limiters.limited("rate_limited(a,l).with_state(s).layer(cors())"),
            Some(vec!["a"])
        );
        for outside in [
            "rate_limited(a,l).route(path,get(b))",
            "rate_limited(a,l).nest(path,b)",
            "rate_limited(a,l).layer(cors()).fallback(b)",
            "rate_limited(a,l).route(path,get(b)).layer(cors())",
        ] {
            assert_eq!(limiters.limited(outside), None, "{outside}");
        }
    }

    #[test]
    fn limiters_resolve_paths_and_renames() {
        let imports = Imports::parse(
            "use crate::rate_limits::rate_limited as limit;\nuse crate::rate_limits;\nuse baukit_ratelimit::layers;\nuse baukit_push::{DeviceRegistry, push_sign_off_router};\nuse crate::cors::allow as rate_limited;",
        );
        let renamed = Limiters::of_file("", &imports);
        for call in [
            "limit(mcp,late)",
            "rate_limits::rate_limited(mcp,late)",
            "layers(mcp,store)",
            "push_sign_off_router(registry,store,limits)",
            "baukit_push::push_sign_off_router(registry,store,limits)",
            "crate::x::protect_routes(mcp)",
        ] {
            assert!(renamed.limited(call).is_some(), "{call}");
        }
        for call in [
            "rate_limited(mcp)",
            "not_rate_limited(mcp)",
            "rate_limited::other(mcp)",
            "crate::push::push_sign_off_router(registry)",
            "self.rate_limited(mcp)",
        ] {
            assert_eq!(renamed.limited(call), None, "{call}");
        }
        let none = Imports::default();
        assert_eq!(Limiters::of_file("", &none).limited("layers(mcp)"), None);
    }
}
