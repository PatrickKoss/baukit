//! Follows a router into the functions and the loops that merge it.

use super::{after_call, block, functions, top_level_parts};

/// Stands for a call in the code around it, so that its result can be followed like a binding.
const CALL_RESULT: &str = "call_result";

/// Whether `body` merges `router` by name, or as an element of an array that it merges one by one.
pub(super) fn merged(body: &str, router: &str) -> bool {
    body.contains(&format!(".merge({router})"))
        || body.match_indices('[').any(|(start, _)| {
            let before = &body[..start];
            let before = before.strip_suffix("vec!").unwrap_or(before);
            let Some(elements) = block(&body[start + 1..], '[', ']') else {
                return false;
            };
            let after = &body[start + elements.len() + 2..];
            top_level_parts(elements, ',').any(|element| element == router)
                && merges_array(body, before, after)
        })
}

/// Whether the array between `before` and `after` in `body` has each element merged: by a `for` loop,
/// by `.fold` or `.for_each`, or through the `let` binding that holds it.
fn merges_array(body: &str, before: &str, after: &str) -> bool {
    let iterated = ITERATORS
        .iter()
        .find_map(|iterator| after.strip_prefix(iterator));
    if let Some(chain) = iterated
        && let Some(call) = [".fold(", ".for_each("]
            .iter()
            .find_map(|method| chain.strip_prefix(method))
    {
        return block(call, '(', ')').is_some_and(merges_last_parameter);
    }
    let before = before.strip_suffix('&').unwrap_or(before);
    if let Some(element) = before
        .strip_suffix("in")
        .and_then(|header| header.rsplit_once("for"))
        .map(|(_, element)| element)
    {
        return identifier(element)
            && iterated
                .unwrap_or(after)
                .strip_prefix('{')
                .and_then(|looped| block(looped, '{', '}'))
                .is_some_and(|looped| looped.contains(&format!(".merge({element})")));
    }
    let statement = before.rsplit([';', '{', '}']).next().unwrap_or(before);
    statement
        .strip_prefix("letmut")
        .or_else(|| statement.strip_prefix("let"))
        .and_then(|binding| binding.strip_suffix('='))
        .is_some_and(|binding| {
            identifier(binding) && after.starts_with(';') && merges_each(body, binding)
        })
}

/// Whether `body` merges the result of `call`, a function name with its opening parenthesis, where it
/// stands as an argument or as an element of an array.
pub(super) fn passed_as_argument(body: &str, call: &str, graph: &str) -> bool {
    body.match_indices(call).any(|(index, _)| {
        let before = &body[..index];
        let Some(after) = after_call(&body[index + call.len()..]) else {
            return false;
        };
        if !before.ends_with(['(', ',', '[']) || !after.starts_with([')', ',', ']']) {
            return false;
        }
        let body = format!("{before}{CALL_RESULT}{after}");
        merged(&body, CALL_RESULT) || passed_to_merging_function(&body, &[CALL_RESULT], graph)
    })
}

/// Whether `caller` passes one of `bindings` to a function in `graph` that merges that parameter.
pub(super) fn passed_to_merging_function(caller: &str, bindings: &[&str], graph: &str) -> bool {
    functions(graph).any(|(name, parameters, body)| {
        parameters.split(',').enumerate().any(|(index, parameter)| {
            let Some((parameter, _)) = parameter.split_once(':') else {
                return false;
            };
            let direct = merged(body, parameter);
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
    [".fold(", ".for_each("]
        .iter()
        .any(|method| chain.split(method).skip(1).any(merges_last_parameter))
}

fn merges_last_parameter(call: &str) -> bool {
    call.split_once('|')
        .and_then(|(_, header)| header.split_once('|'))
        .is_some_and(|(parameters, closure)| {
            let element = parameters.rsplit(',').next().unwrap_or(parameters);
            identifier(element) && closure.contains(&format!(".merge({element})"))
        })
}

fn identifier(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether the iterable `argument` yields `binding`: an array, `vec!` or local array binding that
/// lists it or that it is pushed to, also through `.into_iter()`, `.iter()` and `.chain(..)`.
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
            let pushed = statement
                .strip_suffix(&format!("{name}.push({binding})"))
                .is_some_and(|before| before.is_empty() || before.ends_with('}'));
            pushed
                || ["let", "letmut"].iter().any(|keyword| {
                    statement
                        .strip_prefix(&format!("{keyword}{name}="))
                        .is_some_and(|array| lists(array, binding))
                })
        })
}

#[cfg(test)]
mod tests {
    use super::super::{called_result_merged, router_merged, unwrap_limited_merges};
    use crate::rust_paths::Imports;

    fn unwrap_rate_limited(code: &str) -> String {
        unwrap_limited_merges(code, &Imports::default())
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
            "asyncfnrun(){letmutlate=vec![platform];letmcp=baukit_mcp::router(config);late.push(mcp);merge_rate_limited(core,api,late)}",
            "asyncfnrun(){letmutlate=vec![platform];letmcp=baukit_mcp::router(config);ifenabled{paths.push(route);}late.push(mcp);merge_rate_limited(core,api,late)}",
        ] {
            assert!(router_merged(caller, &fold), "{caller}");
        }
        for caller in [
            "asyncfnrun(){letmutlate=vec![platform];letmcp=baukit_mcp::router(config);other.push(mcp);merge_rate_limited(core,api,late)}",
            "asyncfnrun(){letmutlate=vec![platform];letmcp=baukit_mcp::router(config);stale.push(mcp);merge_rate_limited(core,api,late)}",
            "asyncfnrun(){letmutlate=vec![platform];letmcp=baukit_mcp::router(config);late.push(mcp.reset());merge_rate_limited(core,api,late)}",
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

    #[test]
    fn a_helper_that_lists_its_parameters_and_merges_each_counts() {
        let fold = "fnlimited(platform:Router,mcp:Router,limits:&L)->Router{[platform,mcp,other()].into_iter().fold(Router::new(),|routes,router|routes.merge(rate_limited(router,limits)))}";
        let looped = "fnlimited(platform:Router,mcp:Router,limits:&L)->Router{letmutroutes=Router::new();forrouterin[platform,mcp]{routes=routes.merge(rate_limited(router,limits));}routes}";
        let bound = "fnlimited(platform:Router,mcp:Router,limits:&L)->Router{letlate=vec![platform,mcp];late.into_iter().fold(Router::new(),|routes,router|routes.merge(rate_limited(router,limits)))}";
        let callers = [
            "asyncfnrun(){letmcp=mcp_router(config).await?;api.merge(limited(platform,mcp,&limits))}",
            "asyncfnrun(){letlate=limited(platform.router,mcp_router(config,[a,b]).await?,&limits);}",
        ];
        for helper in [fold, looped, bound] {
            let graph = unwrap_rate_limited(helper);
            for caller in callers {
                assert!(
                    called_result_merged(caller, "mcp_router", &graph),
                    "{caller} {helper}"
                );
            }
            assert!(router_merged(
                "fnrun(){letlate=limited(platform,baukit_mcp::router(config),&limits);}",
                &graph
            ));
            for broken in [
                helper.replace("platform,mcp,other()]", "platform,other()]"),
                helper.replace("[platform,mcp]", "[platform]"),
                helper.replace("rate_limited(router", "cors(router"),
                helper.replace(".merge(rate_limited(router,limits))", ""),
            ] {
                if broken == helper {
                    continue;
                }
                let graph = unwrap_rate_limited(&broken);
                for caller in callers {
                    assert!(
                        !called_result_merged(caller, "mcp_router", &graph),
                        "{caller} {broken}"
                    );
                }
            }
            assert!(!called_result_merged(
                "asyncfnrun(){letlate=limited(platform,consume(mcp_router(config).await?),&limits);}",
                "mcp_router",
                &graph
            ));
        }
    }

    #[test]
    fn a_helper_merges_only_the_collection_it_was_given() {
        let caller = "fnrun(){letmcp=baukit_mcp::router(config);merge_rate_limited(api,vec![mcp])}";
        for helper in [
            "fnmerge_rate_limited(mutapi:Router,routers:Vec<Router>)->Router{forrouterinrouters{log(router);}api}",
            "fnmerge_rate_limited(api:Router,routers:Vec<Router>)->Router{other_routers.into_iter().fold(api,|api,router|api.merge(router))}",
        ] {
            assert!(!router_merged(caller, helper), "{helper}");
        }
    }

    #[test]
    fn a_router_changed_before_it_is_passed_on_does_not_count() {
        let graph = "fnlimited(platform:Router,mcp:Router)->Router{[platform,mcp].into_iter().fold(Router::new(),|routes,router|routes.merge(router))}";
        assert!(called_result_merged(
            "asyncfnrun(){letlate=limited(platform,mcp_router(config));}",
            "mcp_router",
            graph
        ));
        assert!(!called_result_merged(
            "asyncfnrun(){letlate=limited(platform,mcp_router(config).route_layer(deny));}",
            "mcp_router",
            graph
        ));
        assert!(!called_result_merged(
            "asyncfnrun(){api.merge(mcp_router(config).route_layer(deny))}",
            "mcp_router",
            ""
        ));
    }
}
