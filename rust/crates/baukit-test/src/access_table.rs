use std::{collections::BTreeSet, fmt};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode},
};
use baukit_auth::{
    ApiToken, Principal,
    access::{Access, AccessTable},
};
use jiff::Timestamp;
use serde_json::Value;
use tower::ServiceExt as _;
use utoipa::openapi::OpenApi;
use uuid::Uuid;

use crate::security_probe::path_parameters;

const PATH_VALUE: &str = "00000000-0000-0000-0000-000000000000";
const SUBJECT: &str = "access-table-agent";
const DENIED_CODE: &str = "permission_denied";
const MAX_ANSWER_BYTES: usize = 64 * 1024;

/// The account that one request of [`check_access_table_with_callers`] comes from.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccessTableCaller {
    /// The subject of the principal.
    pub subject: String,
    /// The owner of the API token, which is also the id of the token.
    pub owner_id: Uuid,
}

/// What a passing [`check_access_table`] covered.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccessTableReport {
    /// Routes that refused every caller without the right, as `METHOD /path`.
    pub guarded: Vec<String>,
    /// Routes that the table declares public. The check does not call them.
    pub public: Vec<String>,
}

impl fmt::Display for AccessTableReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            formatter,
            "{} route(s) refuse a caller without the right",
            self.guarded.len()
        )?;
        for route in &self.public {
            writeln!(formatter, "public: {route}")?;
        }
        Ok(())
    }
}

/// Routes that do not follow their [`AccessTable`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccessTableViolations {
    violations: Vec<String>,
}

impl AccessTableViolations {
    /// Returns one entry per wrong answer, each starting with `METHOD /path`.
    #[must_use]
    pub fn violations(&self) -> &[String] {
        &self.violations
    }
}

impl fmt::Display for AccessTableViolations {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "routes do not follow the access table:")?;
        for violation in &self.violations {
            writeln!(formatter, "- {violation}")?;
        }
        Ok(())
    }
}

impl std::error::Error for AccessTableViolations {}

/// Calls every route of `table` without the right it needs and expects a refusal.
///
/// Pass the router the product serves, with [`enforce_access`](baukit_auth::access::enforce_access)
/// and the authentication layer, and without its rate limiter. The check covers the rules of routes
/// that `document` leaves out, too.
///
/// - Without a credential each route answers 401, unless it is public.
/// - A route with permissions answers 403 `permission_denied` to an API token that has every permission of
///   the table except one, once for each permission the route needs.
/// - A route for sessions answers the same to an API token with every permission of the table.
///
/// A handler that sits outside the layer answers something else, and the error names it. It has then
/// run, so use a test database. No request has a body, and each path parameter is a nil UUID.
///
/// The check sends no token. It puts a [`Principal`] into the request extensions, which
/// [`establish_principal`](baukit_auth::establish_principal) keeps when a request has no
/// `Authorization` header. It cannot see a rule whose method the router lacks, because the layer
/// answers 403 there as well.
///
/// ```no_run
/// # async fn product_test(
/// #     router: axum::Router,
/// #     table: baukit_auth::access::AccessTable,
/// #     document: utoipa::openapi::OpenApi,
/// # ) {
/// baukit_test::assert_access_table(&router, &table, &document).await;
/// # }
/// ```
///
/// # Errors
///
/// Returns [`AccessTableViolations`] with one entry per wrong answer and per operation of `document`
/// without a rule.
pub async fn check_access_table(
    router: &Router,
    table: &AccessTable,
    document: &OpenApi,
) -> Result<AccessTableReport, AccessTableViolations> {
    check_access_table_with_callers(router, table, document, async || AccessTableCaller {
        subject: SUBJECT.to_owned(),
        owner_id: Uuid::nil(),
    })
    .await
}

/// Runs [`check_access_table`] and asks `next_caller` for the account of each request with a token.
///
/// Use it when a layer outside `enforce_access` limits the requests of an account. With one account
/// for all requests such a layer answers 429 before the access rule does. `next_caller` can create
/// the account in the test database.
///
/// ```no_run
/// # async fn product_test(
/// #     router: axum::Router,
/// #     table: baukit_auth::access::AccessTable,
/// #     document: utoipa::openapi::OpenApi,
/// # ) {
/// use baukit_test::AccessTableCaller;
/// use uuid::Uuid;
///
/// let next_caller = async || {
///     let owner_id = Uuid::new_v4();
///     AccessTableCaller { subject: format!("account-{owner_id}"), owner_id }
/// };
/// baukit_test::assert_access_table_with_callers(&router, &table, &document, next_caller).await;
/// # }
/// ```
///
/// # Errors
///
/// Returns the same [`AccessTableViolations`] as [`check_access_table`].
pub async fn check_access_table_with_callers(
    router: &Router,
    table: &AccessTable,
    document: &OpenApi,
    mut next_caller: impl AsyncFnMut() -> AccessTableCaller,
) -> Result<AccessTableReport, AccessTableViolations> {
    let every_permission = every_permission(table);
    let mut violations = undeclared(table, document);
    let mut report = AccessTableReport {
        guarded: Vec::new(),
        public: Vec::new(),
    };
    for (method, path, access) in table.rules() {
        let label = format!("{method} {path}");
        if access == Access::Public {
            report.public.push(label);
            continue;
        }
        let anonymous = send(router, method, path, None).await;
        if anonymous.status != StatusCode::UNAUTHORIZED {
            violations.push(format!(
                "{label}: without a credential: expected 401, got {anonymous}"
            ));
        }
        for agent in refused_agents(access, &every_permission) {
            let principal = agent.principal(next_caller().await);
            let answer = send(router, method, path, Some(principal)).await;
            if !answer.denies_permission() {
                violations.push(format!(
                    "{label}: {}: expected 403 {DENIED_CODE}, got {answer}",
                    agent.name
                ));
            }
        }
        report.guarded.push(label);
    }
    if violations.is_empty() {
        Ok(report)
    } else {
        Err(AccessTableViolations { violations })
    }
}

/// Panics listing every route that does not follow `table`.
///
/// Prints how many routes it checked and which ones are public.
///
/// # Panics
///
/// Panics with all violations found by [`check_access_table`].
pub async fn assert_access_table(
    router: &Router,
    table: &AccessTable,
    document: &OpenApi,
) -> AccessTableReport {
    report_or_panic(check_access_table(router, table, document).await)
}

/// Runs [`assert_access_table`] and asks `next_caller` for the account of each request with a token.
///
/// # Panics
///
/// Panics with all violations found by [`check_access_table_with_callers`].
pub async fn assert_access_table_with_callers(
    router: &Router,
    table: &AccessTable,
    document: &OpenApi,
    next_caller: impl AsyncFnMut() -> AccessTableCaller,
) -> AccessTableReport {
    report_or_panic(check_access_table_with_callers(router, table, document, next_caller).await)
}

fn report_or_panic(result: Result<AccessTableReport, AccessTableViolations>) -> AccessTableReport {
    match result {
        Ok(report) => {
            println!("{report}");
            report
        }
        Err(error) => panic!("{error}"),
    }
}

struct Agent {
    name: String,
    permissions: Vec<&'static str>,
}

impl Agent {
    fn principal(&self, caller: AccessTableCaller) -> Principal {
        let token = ApiToken {
            id: caller.owner_id,
            owner_id: caller.owner_id,
            name: SUBJECT.to_owned(),
            display_prefix: String::new(),
            grants: self.permissions.iter().copied().map(Into::into).collect(),
            write_limit_per_day: None,
            spend_limit_per_day: None,
            created_at: Timestamp::UNIX_EPOCH,
            expires_at: None,
            last_used_at: None,
            revoked_at: None,
        };
        Principal::from_api_token(caller.subject, token)
    }
}

fn every_permission(table: &AccessTable) -> BTreeSet<&'static str> {
    table
        .rules()
        .filter_map(|(_, _, access)| match access {
            Access::Granted(permissions) => Some(permissions),
            Access::Public | Access::SessionOnly => None,
        })
        .flatten()
        .map(|permission| permission.as_str())
        .collect()
}

fn refused_agents(access: Access, every_permission: &BTreeSet<&'static str>) -> Vec<Agent> {
    match access {
        Access::Public => Vec::new(),
        Access::SessionOnly => vec![Agent {
            name: "an API token with every permission".to_owned(),
            permissions: every_permission.iter().copied().collect(),
        }],
        Access::Granted(needed) => needed
            .iter()
            .map(|missing| Agent {
                name: format!("an API token without {missing}"),
                permissions: every_permission
                    .iter()
                    .copied()
                    .filter(|permission| *permission != missing.as_str())
                    .collect(),
            })
            .collect(),
    }
}

fn undeclared(table: &AccessTable, document: &OpenApi) -> Vec<String> {
    baukit_openapi::operations(document)
        .into_iter()
        .filter(|(method, path)| {
            !table.rules().any(|(declared, declared_path, _)| {
                declared_path == *path
                    && (declared == method || (declared == Method::GET && method == Method::HEAD))
            })
        })
        .map(|(method, path)| format!("{method} {path}: the document has it, the table does not"))
        .collect()
}

struct Answer {
    status: StatusCode,
    code: Option<String>,
}

impl Answer {
    fn denies_permission(&self) -> bool {
        self.status == StatusCode::FORBIDDEN && self.code.as_deref() == Some(DENIED_CODE)
    }
}

impl fmt::Display for Answer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.status.as_u16())?;
        if let Some(code) = &self.code {
            write!(formatter, " {code}")?;
        }
        match self.status {
            StatusCode::NOT_FOUND => {
                formatter.write_str(" (the router has no such route, or its handler ran)")
            }
            StatusCode::TOO_MANY_REQUESTS => formatter.write_str(
                " (pass the router without its rate limiter, or use \
                 check_access_table_with_callers for a limit per account)",
            ),
            _ => Ok(()),
        }
    }
}

async fn send(router: &Router, method: &Method, path: &str, caller: Option<Principal>) -> Answer {
    let mut request = Request::new(Body::empty());
    *request.method_mut() = method.clone();
    *request.uri_mut() = uri(path)
        .parse()
        .expect("a path of the access table is a valid URI");
    if let Some(principal) = caller {
        request.extensions_mut().insert(principal);
    }
    let response = match router.clone().oneshot(request).await {
        Ok(response) => response,
        Err(never) => match never {},
    };
    let status = response.status();
    let code = to_bytes(response.into_body(), MAX_ANSWER_BYTES)
        .await
        .ok()
        .and_then(|body| serde_json::from_slice::<Value>(&body).ok())
        .and_then(|body| Some(body.pointer("/error/code")?.as_str()?.to_owned()));
    Answer { status, code }
}

fn uri(path: &str) -> String {
    path_parameters(path)
        .into_iter()
        .fold(path.to_owned(), |uri, name| {
            uri.replace(&format!("{{{name}}}"), PATH_VALUE)
        })
}
