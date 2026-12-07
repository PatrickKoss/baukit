use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::{
    Manifest, doctor_layout, identity,
    rust_paths::{Imports, limiting_wrapper},
};

fn source(
    root: &Path,
    manifest: &Manifest,
    key: &str,
    paths: &[PathBuf],
    production: bool,
) -> Result<String> {
    let paths = match manifest.doctor.sources.get(key) {
        Some(relative) => identity::library_sources(&doctor_layout::product_path(root, relative)?)?
            .into_iter()
            .collect(),
        None => paths.to_vec(),
    };
    let mut code = String::new();
    for path in paths {
        if !path.is_file() {
            continue;
        }
        let text = crate::doctor_layout::read_text(path)?;
        let symbols = if production {
            production_symbols(&text)
        } else {
            doctor_layout::symbols(&text, true)
        };
        let compact = symbols.split_whitespace().collect::<String>();
        if key == "mcp_drift"
            && !["tool_schema(", "service_schema(", "capability_schema("]
                .iter()
                .any(|name| compact.contains(name))
        {
            continue;
        }
        code.push_str(&unwrap_limited_merges(&compact, &file_imports(&text)));
    }
    Ok(code)
}

fn file_imports(text: &str) -> Imports {
    Imports::parse(&doctor_layout::symbols(text, true))
}

mod modules;

const MERGE: &str = ".merge(";
/// Rewrites `.merge(w(x, ..))` for each IP-limiting wrapper `w` (see [`limiting_wrapper`]) to
/// `.merge(x)` so the merge checks see the router, also when `x` is a call.
fn unwrap_limited_merges(code: &str, imports: &Imports) -> String {
    let mut output = String::with_capacity(code.len());
    let mut rest = code;
    while let Some(start) = rest.find(MERGE) {
        let (before, merge) = rest.split_at(start);
        output.push_str(before);
        let call = &merge[MERGE.len()..];
        let Some(wrapper) = limiting_wrapper(call, imports) else {
            output.push_str(MERGE);
            rest = call;
            continue;
        };
        let arguments = &call[wrapper..];
        let wrapped = block(arguments, '(', ')').and_then(|inner| {
            let first = top_level_parts(inner, ',').next()?;
            let tail = &arguments[inner.len() + 1..];
            let tried = usize::from(tail.starts_with('?'));
            (!first.is_empty() && tail[tried..].starts_with(')'))
                .then_some((first, inner.len() + tried))
        });
        match wrapped {
            Some((first, inner)) => {
                output.push_str(".merge(");
                output.push_str(first);
                output.push(')');
                rest = &arguments[inner + 2..];
            }
            None => {
                output.push_str(MERGE);
                output.push_str(&call[..wrapper]);
                rest = arguments;
            }
        }
    }
    output.push_str(rest);
    output
}

fn production_symbols(text: &str) -> String {
    let symbols = doctor_layout::symbols(text, true);
    let compact = symbols.split_whitespace().collect::<String>();
    let mut remaining = compact.as_str();
    let mut code = String::new();
    while let Some((before, item)) = remaining.split_once("#[cfg(test)]") {
        code.push_str(before);
        let Some(index) = item.find(['{', ';']) else {
            return code;
        };
        let suffix = &item[index + 1..];
        if item[index..].starts_with(';') {
            remaining = suffix;
        } else if let Some(body) = block(suffix, '{', '}') {
            remaining = &suffix[body.len() + 1..];
        } else {
            return code;
        }
    }
    code.push_str(remaining);
    code
}

fn require(found: bool, label: &str, failures: &mut Vec<String>) {
    if !found {
        failures.push(format!(
            "missing remote MCP {label} in declared Cargo packages"
        ));
    }
}

fn config_bindings(code: &str, borrowed: bool) -> Vec<&str> {
    let kinds = if borrowed {
        [":&baukit_mcp::McpConfig", ":&McpConfig"]
    } else {
        [":baukit_mcp::McpConfig", ":McpConfig"]
    };
    kinds
        .into_iter()
        .flat_map(|kind| code.split(kind).take(code.matches(kind).count()))
        .filter_map(|prefix| {
            prefix
                .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .next()
        })
        .map(|field| field.strip_prefix("pub").unwrap_or(field))
        .filter(|field| !field.is_empty())
        .collect()
}

fn validates_config(code: &str, bindings: &[&str]) -> bool {
    bindings.iter().any(|binding| {
        code.match_indices(&format!("{binding}.validate("))
            .any(|(index, _)| {
                index == 0
                    || !code[..index].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
            })
    })
}

fn block(code: &str, open: char, close: char) -> Option<&str> {
    let mut depth = 1;
    code.char_indices().find_map(|(index, character)| {
        if character == open {
            depth += 1;
        } else if character == close {
            depth -= 1;
        }
        (depth == 0).then_some(&code[..index])
    })
}

fn functions(code: &str) -> impl Iterator<Item = (&str, &str, &str)> {
    code.match_indices("fn").filter_map(|(index, _)| {
        let function = &code[index + "fn".len()..];
        let (signature, body) = function.split_once('{')?;
        let (name, parameters) = signature.split_once('(')?;
        let name = name.split_once('<').map_or(name, |(name, _)| name);
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return None;
        }
        Some((name, block(parameters, '(', ')')?, block(body, '{', '}')?))
    })
}

fn router_merged(router: &str, graph: &str) -> bool {
    functions(router).any(|(_, _, caller)| {
        if caller.contains(".merge(baukit_mcp::router(") {
            return true;
        }
        let bindings = router_bindings(caller).collect::<Vec<_>>();
        if bindings.is_empty() {
            return false;
        }
        if bindings
            .iter()
            .any(|binding| caller.contains(&format!(".merge({binding})")))
        {
            return true;
        }
        passed_to_merging_function(caller, &bindings, graph)
    })
}

/// Whether `caller` passes one of `bindings` to a function in `graph` that merges that parameter.
fn passed_to_merging_function(caller: &str, bindings: &[&str], graph: &str) -> bool {
    functions(graph).any(|(name, parameters, body)| {
        parameters.split(',').enumerate().any(|(index, parameter)| {
            let Some((parameter, _)) = parameter.split_once(':') else {
                return false;
            };
            let direct = body.contains(&format!(".merge({parameter})"));
            if !direct && !merges_each(body, parameter) {
                return false;
            }
            caller.split(&format!("{name}(")).skip(1).any(|call| {
                block(call, '(', ')')
                    .and_then(|arguments| top_level_parts(arguments, ',').nth(index))
                    .is_some_and(|argument| {
                        bindings.contains(&argument)
                            || (!direct
                                && bindings
                                    .iter()
                                    .any(|binding| carries(caller, argument, binding)))
                    })
            })
        })
    })
}

const ITERATORS: [&str; 2] = [".into_iter()", ".iter()"];

/// Whether `body` merges every element of the iterable `parameter`: `for x in parameter { ..merge(x).. }`
/// or `parameter.into_iter()` followed by a `.fold`/`.for_each` closure whose element is merged.
fn merges_each(body: &str, parameter: &str) -> bool {
    let looped = [
        String::new(),
        ITERATORS[0].to_owned(),
        ITERATORS[1].to_owned(),
    ]
    .iter()
    .any(|iterator| {
        body.split(&format!("in{parameter}{iterator}{{"))
            .take(body.matches(&format!("in{parameter}{iterator}{{")).count())
            .any(|before| {
                before.rsplit_once("for").is_some_and(|(_, element)| {
                    identifier(element) && body.contains(&format!(".merge({element})"))
                })
            })
    });
    if looped {
        return true;
    }
    ITERATORS.iter().any(|iterator| {
        body.split_once(&format!("{parameter}{iterator}"))
            .is_some_and(|(before, after)| {
                !before.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                    && closure_merges_element(after)
            })
    })
}

fn closure_merges_element(chain: &str) -> bool {
    [".fold(", ".for_each("].iter().any(|method| {
        chain.split(method).skip(1).any(|call| {
            call.split_once('|')
                .and_then(|(_, header)| header.split_once('|'))
                .is_some_and(|(parameters, closure)| {
                    let element = parameters.rsplit(',').next().unwrap_or(parameters);
                    identifier(element) && closure.contains(&format!(".merge({element})"))
                })
        })
    })
}

fn identifier(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether the iterable `argument` yields `binding`: an array, `vec!` or local array binding that
/// lists it, also through `.into_iter()`, `.iter()` and `.chain(..)`.
fn carries(caller: &str, argument: &str, binding: &str) -> bool {
    let mut items = Vec::new();
    let mut rest = argument;
    let head_end = rest.find(".").unwrap_or(rest.len());
    items.push(&rest[..head_end]);
    rest = &rest[head_end..];
    while !rest.is_empty() {
        if let Some(next) = ITERATORS
            .iter()
            .find_map(|iterator| rest.strip_prefix(iterator))
        {
            rest = next;
            continue;
        }
        let Some(chained) = rest.strip_prefix(".chain(") else {
            return false;
        };
        let Some(inner) = block(chained, '(', ')') else {
            return false;
        };
        items.push(inner);
        rest = &chained[inner.len() + 1..];
    }
    items.iter().any(|item| {
        let item = ITERATORS
            .iter()
            .find_map(|iterator| item.strip_suffix(iterator))
            .unwrap_or(item);
        item == binding || lists(item, binding) || bound_array_lists(caller, item, binding)
    })
}

fn lists(array: &str, binding: &str) -> bool {
    let array = array.strip_prefix("vec!").unwrap_or(array);
    array
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .is_some_and(|inner| top_level_parts(inner, ',').any(|element| element == binding))
}

fn bound_array_lists(caller: &str, name: &str, binding: &str) -> bool {
    identifier(name)
        && top_level_parts(caller, ';').any(|statement| {
            ["let", "letmut"].iter().any(|keyword| {
                statement
                    .strip_prefix(&format!("{keyword}{name}="))
                    .is_some_and(|array| lists(array, binding))
            })
        })
}

fn top_level_parts(code: &str, delimiter: char) -> impl Iterator<Item = &str> {
    let mut depth = 0_usize;
    code.split(move |character| {
        let split = depth == 0 && character == delimiter;
        match character {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        split
    })
}

fn block_returns_router(body: &str) -> bool {
    top_level_parts(body, ';')
        .last()
        .is_some_and(router_expression)
}

fn router_expression(expression: &str) -> bool {
    if let Some(call) = expression.strip_prefix("baukit_mcp::router(") {
        return after_call(call) == Some("");
    }
    if let Some(body) = expression.strip_prefix('{') {
        return block(body, '{', '}')
            .is_some_and(|inner| inner.len() + 1 == body.len() && block_returns_router(inner));
    }
    if !expression.starts_with("if") && !expression.starts_with("match") {
        return false;
    }
    let header = top_level_parts(expression, '{')
        .next()
        .unwrap_or(expression);
    let Some(body) = expression.get(header.len() + 1..) else {
        return false;
    };
    let Some(inner) = block(body, '{', '}') else {
        return false;
    };
    let suffix = &body[inner.len() + 1..];
    if expression.starts_with("match") {
        return suffix.is_empty()
            && top_level_parts(inner, ',').any(|arm| {
                arm.split_once("=>")
                    .is_some_and(|(_, result)| router_expression(result))
            });
    }
    suffix
        .strip_prefix("else")
        .is_some_and(|alternative| block_returns_router(inner) || router_expression(alternative))
}

fn router_bindings(body: &str) -> impl Iterator<Item = &str> {
    top_level_parts(body, ';').filter_map(|statement| {
        let prefix = top_level_parts(statement, '=').next()?;
        let declaration = prefix
            .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next()?;
        let binding = declaration
            .strip_prefix("letmut")
            .or_else(|| declaration.strip_prefix("let"))?;
        let expression = statement.get(prefix.len() + 1..)?;
        (!binding.is_empty() && router_expression(expression)).then_some(binding)
    })
}

fn after_call(call: &str) -> Option<&str> {
    let arguments = block(call, '(', ')')?;
    let suffix = &call[arguments.len() + 1..];
    let suffix = suffix.strip_prefix(".await").unwrap_or(suffix);
    Some(suffix.strip_prefix('?').unwrap_or(suffix))
}

fn returns_mcp_router(body: &str) -> bool {
    let terminated = body.ends_with(';');
    let body = body.strip_suffix(';').unwrap_or(body);
    let Some((prefix, call)) = body.rsplit_once("baukit_mcp::router(") else {
        return false;
    };
    let prefix = prefix.rsplit([';', '{', '}']).next().unwrap_or(prefix);
    (!terminated || prefix.starts_with("return"))
        && matches!(
            (prefix, after_call(call)),
            ("" | "return", Some("")) | ("Ok(" | "returnOk(", Some(")"))
        )
}

fn called_result_merged(code: &str, name: &str, graph: &str) -> bool {
    let call = format!("{name}(");
    functions(code).any(|(_, _, body)| {
        body.match_indices(&call).any(|(index, _)| {
            let prefix = &body[..index];
            if prefix.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_' || c == ':') {
                return false;
            }
            let Some(suffix) = after_call(&body[index + call.len()..]) else {
                return false;
            };
            if prefix.ends_with(".merge(") && suffix.starts_with(')') {
                return true;
            }
            let Some(binding) = prefix.strip_suffix('=') else {
                return false;
            };
            if !suffix.starts_with(';') {
                return false;
            }
            let binding = binding
                .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .next()
                .unwrap_or(binding);
            let binding = binding
                .strip_prefix("letmut")
                .or_else(|| binding.strip_prefix("let"))
                .unwrap_or(binding);
            !binding.is_empty()
                && (body.contains(&format!(".merge({binding})"))
                    || passed_to_merging_function(body, &[binding], graph))
        })
    })
}

fn qualified_function(krate: &doctor_layout::RustCrate, path: &Path, name: &str) -> Option<String> {
    let mut parts = vec![krate.name.replace('-', "_")];
    if path != krate.library {
        let module = path
            .strip_prefix(krate.library.parent()?)
            .ok()?
            .with_extension("");
        parts.extend(
            module
                .components()
                .map(|component| component.as_os_str().to_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()?,
        );
        if parts.last().is_some_and(|part| part == "mod") {
            parts.pop();
        }
    }
    parts.push(name.to_owned());
    Some(parts.join("::"))
}

fn compact_production_code(path: &Path) -> Result<(String, Imports)> {
    let text = crate::doctor_layout::read_text(path)?;
    let imports = file_imports(&text);
    let code = unwrap_limited_merges(
        &production_symbols(&text)
            .split_whitespace()
            .collect::<String>(),
        &imports,
    );
    Ok((code, imports))
}

/// Whether a returned MCP router is merged, and the glob imports that could hide its caller.
#[derive(Default)]
struct ReturnedRouter {
    merged: bool,
    globs: Vec<String>,
}

/// Whether a call to `name` in module `target` of `krate`, under any path or `use` item that
/// resolves to it, has its result merged. Glob imports that reach `target` go to `globs`.
fn module_call_merged(
    krate: &doctor_layout::RustCrate,
    target: &[String],
    name: &str,
    graph: &str,
    globs: &mut Vec<String>,
) -> Result<bool> {
    let crate_name = krate.name.replace('-', "_");
    for path in &krate.sources {
        let Some(caller) = modules::module_path(krate, path)? else {
            continue;
        };
        let (code, imports) = compact_production_code(path)?;
        let mut calls = modules::call_paths(&caller, target, name);
        calls.extend(modules::import_paths(
            &caller,
            &crate_name,
            &imports,
            target,
            name,
        ));
        if calls
            .iter()
            .any(|call| called_result_merged(&code, call, graph))
        {
            return Ok(true);
        }
        globs.extend(
            imports
                .globs
                .iter()
                .filter(|glob| modules::glob_reaches(&caller, &crate_name, glob, target))
                .map(|glob| format!("`use {}::*` in {}", glob.join("::"), path.display())),
        );
    }
    Ok(false)
}

fn returned_router_merged(
    crates: &[doctor_layout::RustCrate],
    router: &str,
    graph: &str,
) -> Result<ReturnedRouter> {
    let mut result = ReturnedRouter::default();
    for krate in crates {
        for path in &krate.sources {
            let (code, _) = compact_production_code(path)?;
            for (name, _, body) in functions(&code) {
                if !router.contains(body) || !returns_mcp_router(body) {
                    continue;
                }
                result.merged = called_result_merged(&code, name, graph)
                    || qualified_function(krate, path, name)
                        .is_some_and(|qualified| called_result_merged(graph, &qualified, graph));
                if !result.merged
                    && let Some(target) = modules::module_path(krate, path)?
                {
                    result.merged =
                        module_call_merged(krate, &target, name, graph, &mut result.globs)?;
                }
                if result.merged {
                    return Ok(result);
                }
            }
        }
    }
    Ok(result)
}

fn require_router_merge(
    crates: &[doctor_layout::RustCrate],
    router: &str,
    graph: &str,
    failures: &mut Vec<String>,
) -> Result<()> {
    if router_merged(router, graph) {
        return Ok(());
    }
    let returned = returned_router_merged(crates, router, graph)?;
    if returned.merged {
        return Ok(());
    }
    let label = "router mount and auth layer (router merge)";
    if returned.globs.is_empty() {
        require(false, label, failures);
    } else {
        failures.push(format!(
            "missing remote MCP {label} in declared Cargo packages; doctor does not follow glob imports, so import the router function by name instead of {}",
            returned.globs.join(", ")
        ));
    }
    Ok(())
}

fn wrapper_validates_config(code: &str) -> bool {
    functions(code).any(|(name, parameters, body)| {
        code.matches(&format!("{name}(")).count() >= 2
            && validates_config(body, &config_bindings(parameters, true))
    })
}

/// Whether whitespace-free `code` has `impl ToolService for`, with or without generic parameters.
fn implements_tool_service(code: &str) -> bool {
    code.split("impl").skip(1).any(|rest| {
        skip_generic_parameters(rest).is_some_and(|rest| {
            ["ToolServicefor", "baukit_mcp::ToolServicefor"]
                .iter()
                .any(|symbol| rest.starts_with(symbol))
        })
    })
}

fn skip_generic_parameters(rest: &str) -> Option<&str> {
    let Some(parameters) = rest.strip_prefix('<') else {
        return Some(rest);
    };
    let mut depth = 1_usize;
    for (index, character) in parameters.char_indices() {
        match character {
            '<' => depth += 1,
            '>' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return parameters.get(index + 1..);
        }
    }
    None
}

/// Sources of crates that implement MCP tools, and whether any of them depends on baukit-mcp.
fn mcp_tool_sources(
    root: &Path,
    manifest: &Manifest,
    crates: &[doctor_layout::RustCrate],
) -> Result<(Vec<PathBuf>, bool)> {
    let mut tools = Vec::new();
    let mut dependency = false;
    for krate in crates {
        let code = source(root, manifest, "", &krate.sources, true)?;
        if !krate.name.ends_with("-mcp") && !implements_tool_service(&code) {
            continue;
        }
        tools.extend(krate.sources.iter().cloned());
        let cargo: toml::Value =
            toml::from_str(&crate::doctor_layout::read_text(&krate.manifest)?)?;
        dependency |= cargo
            .get("dependencies")
            .and_then(toml::Value::as_table)
            .is_some_and(|dependencies| {
                dependencies.contains_key("baukit-mcp")
                    || dependencies.values().any(|value| {
                        value.get("package").and_then(toml::Value::as_str) == Some("baukit-mcp")
                    })
            });
    }
    Ok((tools, dependency))
}

pub(super) fn validate_wiring(
    root: &Path,
    manifest: &Manifest,
    failures: &mut Vec<String>,
) -> Result<()> {
    let crates = doctor_layout::rust_crates(root, manifest)?;
    let sources = crates
        .iter()
        .flat_map(|krate| krate.sources.iter().cloned())
        .collect::<Vec<_>>();
    let graph = source(root, manifest, "", &sources, true)?;
    let mut tests = crates
        .iter()
        .flat_map(|krate| krate.tests.iter().cloned())
        .collect::<Vec<_>>();
    tests.extend(doctor_layout::files(
        &doctor_layout::backend_manifest(root, manifest)?
            .parent()
            .context("the backend Cargo manifest has no parent directory")?
            .join("tests"),
        "rs",
    )?);
    let (tools, dependency) = mcp_tool_sources(root, manifest, &crates)?;
    require(dependency, "auth layer", failures);
    let router = source(root, manifest, "mcp_router", &sources, true)?;
    require(
        router.contains("baukit_mcp::router("),
        "router mount and auth layer",
        failures,
    );
    require_router_merge(&crates, &router, &graph, failures)?;
    let tools = source(root, manifest, "mcp_tools", &tools, true)?;
    require(
        implements_tool_service(&tools)
            && tools.split("fntools(").skip(1).any(|method| {
                method
                    .split_once('{')
                    .is_some_and(|(_, body)| !body.starts_with('}'))
            }),
        "tool registration and scope enforcement",
        failures,
    );
    require(
        tools.contains("required_scopes:"),
        "scope enforcement",
        failures,
    );
    let config = source(root, manifest, "mcp_config", &sources, true)?;
    let fields = config_bindings(&config, false);
    require(!fields.is_empty(), "resource configuration", failures);
    require(
        validates_config(&config, &fields) || wrapper_validates_config(&graph),
        "configuration validation",
        failures,
    );
    let drift = source(root, manifest, "mcp_drift", &tests, false)?;
    require(
        ["tool_schema(", "service_schema(", "capability_schema("]
            .iter()
            .any(|symbol| drift.contains(symbol))
            && drift.contains("include_str!")
            && drift.contains("assert_eq!"),
        "schema drift check",
        failures,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unwrap_rate_limited(code: &str) -> String {
        unwrap_limited_merges(code, &Imports::default())
    }

    #[test]
    fn production_scan_keeps_code_after_test_modules() {
        let source = r#"
#[cfg ( test )]
mod tests {
    mod nested {
        fn fake() { baukit_mcp::router(test_config); }
    }
    const BRACE: &str = "}";
}
fn run() { api.merge(baukit_mcp::router(config)); }
#[cfg(test)]
mod more_tests { fn fake() { test_config.validate(); } }
fn validate(config: &McpConfig) { config.validate(); }
"#;
        let code = production_symbols(source);
        assert_eq!(
            code,
            "fnrun(){api.merge(baukit_mcp::router(config));}fnvalidate(config:&McpConfig){config.validate();}"
        );
        assert!(router_merged(&code, &code));
        assert!(validates_config(&code, &["config"]));
        let tests_only = production_symbols(
            "#[cfg(test)] mod tests { fn run() { api.merge(baukit_mcp::router(config)); } }",
        );
        assert!(!router_merged(&tests_only, &tests_only));
    }

    #[test]
    fn generic_functions_count_as_router_callers() {
        let code = "asyncfncompose<V:IdentityVerifier>(deps:&Deps<V>){api.merge(baukit_mcp::router(config))}";
        assert!(router_merged(code, code));
    }

    #[test]
    fn conditional_router_follows_branch_results_and_the_merged_binding() {
        for expression in [
            "ifconfig.enabled{baukit_mcp::router(config).await?}else{Router::new()}",
            "ifcheck(Config{enabled:true}){Router::new()}elseifready{baukit_mcp::router(config).await?}else{Router::new()}",
            "matchconfig.enabled{true=>baukit_mcp::router(config).await?,false=>Router::new()}",
            "matchconfig.enabled{true=>{letchecked=check(config);baukit_mcp::router(checked).await?},false=>Router::new()}",
        ] {
            let code = format!("asyncfnrun(){{letmcp={expression};api.merge(mcp)}}");
            assert!(router_merged(&code, &code), "{expression}");
            let unmerged = code.replace(".merge(mcp)", ".merge(other)");
            assert!(!router_merged(&unmerged, &unmerged));
            let unmerged =
                format!("asyncfnrun(){{letmcp={expression};}}fnother(){{api.merge(mcp)}}");
            assert!(!router_merged(&unmerged, &unmerged));
        }
    }

    #[test]
    fn conditional_router_rejects_discarded_branch_values() {
        for expression in [
            "ifready{baukit_mcp::router(config).await?;Router::new()}else{Router::new()}",
            "matchmode{Mcp=>{letunused=baukit_mcp::router(config).await?;Router::new()},_=>Router::new()}",
            "ifready{consume(baukit_mcp::router(config).await?)}else{Router::new()}",
            "ifready{letmcp=baukit_mcp::router(config).await?;Router::new()}else{Router::new()}",
        ] {
            let code = format!("asyncfnrun(){{letmcp={expression};api.merge(mcp)}}");
            assert!(!router_merged(&code, &code), "{expression}");
        }
    }

    #[test]
    fn returned_router_must_be_the_function_result() {
        assert!(returns_mcp_router(
            "if!config.enabled{returnOk(Router::new());}Ok(baukit_mcp::router(config).await?)"
        ));
        assert!(returns_mcp_router("returnbaukit_mcp::router(config);"));
        assert!(!returns_mcp_router(
            "letunused=baukit_mcp::router(config).await?;Ok(Router::new())"
        ));
        assert!(!returns_mcp_router(
            "letunused=Ok(baukit_mcp::router(config).await?);"
        ));
        assert!(!returns_mcp_router("baukit_mcp::router(config);"));
        assert!(!returns_mcp_router(
            "Ok(baukit_mcp::router(config).await?);"
        ));
    }

    #[test]
    fn wrapper_result_must_be_merged_in_its_caller() {
        let name = "product_bin::compose::mcp::router";
        let code = format!("asyncfnrun(){{letmcp={name}(config).await?;api.merge(mcp)}}");
        assert!(called_result_merged(&code, name, ""));
        assert!(called_result_merged(
            &format!("asyncfnrun(){{api.merge({name}(config).await?)}}"),
            name,
            ""
        ));
        for missing in [
            code.replace(".merge(mcp)", ""),
            code.replace(".merge(mcp)", ".merge(other)"),
            code.replace(name, "product_api::router"),
            code.replace(name, &format!("other_{name}")),
            format!("asyncfnrun(){{letmcp={name}(config).await?;}}fnother(){{api.merge(mcp)}}"),
        ] {
            assert!(!called_result_merged(&missing, name, ""), "{missing}");
        }
    }

    #[test]
    fn composition_follows_the_mcp_argument_past_other_router_merges_and_middleware() {
        let router = "fnrun(){letmcp=baukit_mcp::router(config);router_with_routes(state,mcp)}";
        let graph = "pubfnrouter_with_routes(state:State,additional:Router)->Router{Router::new().merge(base).merge(additional).layer(middleware::from_fn(auth))}";
        assert!(router_merged(router, graph));
        assert!(!router_merged(
            router,
            &graph.replace(".merge(additional)", "")
        ));
    }

    #[test]
    fn validation_requires_a_called_wrapper_and_its_typed_parameter() {
        let wrapper = "pubfnvalidate_mcp(provider:Provider,config:&baukit_mcp::McpConfig)->Result<(),Error>{check_provider(provider)?;config.validate()}";
        assert!(!wrapper_validates_config(wrapper));
        let called = format!("{wrapper}validate_mcp(provider,&self.mcp)");
        assert!(wrapper_validates_config(&called));
        assert!(!wrapper_validates_config(
            &called.replace("config.validate()", "other_config.validate()")
        ));
    }

    #[test]
    fn rate_limited_merges_count_as_merges_of_the_wrapped_router() {
        assert_eq!(
            unwrap_rate_limited("letapi=api.merge(rate_limited(mcp,limits.as_ref()));x"),
            "letapi=api.merge(mcp);x"
        );
        assert_eq!(
            unwrap_rate_limited("api.merge(rate_limited("),
            "api.merge(rate_limited("
        );
        assert_eq!(
            unwrap_rate_limited(
                "api.merge(rate_limited(mcp_router(&config,&state).await?,late)).merge(protect_routes(x,late,auth,limits)?)"
            ),
            "api.merge(mcp_router(&config,&state).await?).merge(x)"
        );
        assert_eq!(
            unwrap_rate_limited("api.merge(protect_routes(mcp,late,auth))"),
            "api.merge(mcp)"
        );
        assert_eq!(
            unwrap_rate_limited(
                "api.merge(baukit_ratelimit::layers(mcp,store,options)).merge(layers(other,options)).merge(baukit_http::layers(third,options))"
            ),
            "api.merge(mcp).merge(layers(other,options)).merge(baukit_http::layers(third,options))"
        );
    }

    #[test]
    fn wrapped_wrapper_result_counts_as_merged() {
        let name = "mcp_router";
        for code in [
            "asyncfnrun(){letapi=api.merge(rate_limited(mcp_router(&config).await?,late));}",
            "asyncfnrun(){letmcp=mcp_router(&config).await?;api.merge(rate_limited(mcp,late))}",
        ] {
            assert!(
                called_result_merged(&unwrap_rate_limited(code), name, ""),
                "{code}"
            );
        }
    }

    #[test]
    fn rate_limited_counts_under_any_path_qualification() {
        for wrapper in [
            "rate_limits::rate_limited",
            "crate::compose::rate_limits::rate_limited",
            "super::protect_routes",
        ] {
            assert_eq!(
                unwrap_rate_limited(&format!("api.merge({wrapper}(mcp,late))")),
                "api.merge(mcp)",
                "{wrapper}"
            );
        }
        for outside in [
            "api.merge(not_rate_limited(mcp,late))",
            "api.merge(rate_limits::not_rate_limited(mcp,late))",
            "api.merge(rate_limited::other(mcp,late))",
            "api.merge(other::layers(mcp,late))",
            "api.merge(cors(mcp,late))",
        ] {
            assert_eq!(unwrap_rate_limited(outside), outside);
            assert!(!called_result_merged(
                &format!("fnrun(){{letmcp=mcp_router();{outside}}}"),
                "mcp_router",
                ""
            ));
        }
    }

    #[test]
    fn merge_into_helper_counts_when_it_merges_the_passed_router() {
        let caller = "asyncfnrun(){letmcp=compose::mcp::router(config).await?;merge_into(api,mcp)}";
        let helper = unwrap_rate_limited(
            "fnmerge_into(api:Router,mcp:Router)->Router{api.merge(rate_limits::rate_limited(mcp,late))}",
        );
        assert!(called_result_merged(
            caller,
            "compose::mcp::router",
            &helper
        ));
        let ignoring = "fnmerge_into(api:Router,mcp:Router)->Router{api}";
        assert!(!called_result_merged(
            caller,
            "compose::mcp::router",
            ignoring
        ));
        let outside = unwrap_rate_limited(
            "fnmerge_into(api:Router,mcp:Router)->Router{api.merge(cors(mcp))}",
        );
        assert!(!called_result_merged(
            caller,
            "compose::mcp::router",
            &outside
        ));
    }

    #[test]
    fn helper_that_merges_each_router_of_a_collection_counts() {
        let fold = unwrap_rate_limited(
            "fnmerge_rate_limited(core:&Core,api:Router,routers:implIntoIterator<Item=Router>)->Router{routers.into_iter().fold(api,|api,router|{api.merge(rate_limited(router,core.redis.clone(),&core.rate_limit))})}",
        );
        let looped = unwrap_rate_limited(
            "fnmerge_rate_limited(mutapi:Router,routers:Vec<Router>)->Router{forrouterinrouters{api=api.merge(rate_limited(router,late));}api}",
        );
        for caller in [
            "asyncfnrun(){letmcp=baukit_mcp::router(config);merge_rate_limited(core,api,[platform,mcp])}",
            "asyncfnrun(){letmcp=baukit_mcp::router(config);letlate=[platform,mcp];merge_rate_limited(core,api,late.into_iter().chain(browser))}",
            "asyncfnrun(){letmcp=baukit_mcp::router(config);merge_rate_limited(core,api,other.into_iter().chain(vec![mcp]))}",
        ] {
            assert!(router_merged(caller, &fold), "{caller}");
        }
        assert!(router_merged(
            "fnrun(){letmcp=baukit_mcp::router(config);merge_rate_limited(api,vec![mcp])}",
            &looped
        ));
        for caller in [
            "asyncfnrun(){letmcp=baukit_mcp::router(config);merge_rate_limited(core,api,[platform])}",
            "asyncfnrun(){letmcp=baukit_mcp::router(config);letlate=[platform];merge_rate_limited(core,api,late.into_iter().chain(browser))}",
            "asyncfnrun(){letmcp=baukit_mcp::router(config);merge_rate_limited(core,api,[mcp].into_iter().filter(keep))}",
            "asyncfnrun(){letmcp=baukit_mcp::router(config);merge_rate_limited(core,mcp,[platform])}",
        ] {
            assert!(!router_merged(caller, &fold), "{caller}");
        }
        let unmerged = unwrap_rate_limited(
            "fnmerge_rate_limited(core:&Core,api:Router,routers:implIntoIterator<Item=Router>)->Router{routers.into_iter().fold(api,|api,router|api.merge(cors(router)))}",
        );
        let dropped = "fnmerge_rate_limited(core:&Core,api:Router,routers:implIntoIterator<Item=Router>)->Router{routers.into_iter().fold(api,|api,router|api)}";
        let caller = "asyncfnrun(){letmcp=baukit_mcp::router(config);merge_rate_limited(core,api,[platform,mcp])}";
        assert!(!router_merged(caller, &unmerged));
        assert!(!router_merged(caller, dropped));
    }
}
