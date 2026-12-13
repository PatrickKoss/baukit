use std::fmt;

use serde_json::Value;

use crate::security_probe::{
    Operation, OperationFixtures, RouteExclusion, SecurityTarget, bearer, operations, substitute,
    validate_exclusions,
};

/// What a route does with one caller.
///
/// Any other status, such as a 400 from the body parser, a 3xx or a 5xx, matches no outcome and
/// fails the table: it does not tell whether the route let the caller in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    /// The handler ran and answered 2xx.
    Allowed,
    /// 401: the route does not accept this credential.
    Unauthenticated,
    /// 403: the route knows the caller and refuses.
    Forbidden,
    /// 404: the route does not tell the caller that the resource exists.
    NotFound,
}

impl Access {
    const fn from_status(status: u16) -> Option<Self> {
        match status {
            200..=299 => Some(Self::Allowed),
            401 => Some(Self::Unauthenticated),
            403 => Some(Self::Forbidden),
            404 => Some(Self::NotFound),
            _ => None,
        }
    }
}

impl fmt::Display for Access {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Allowed => "allowed (2xx)",
            Self::Unauthenticated => "401",
            Self::Forbidden => "403",
            Self::NotFound => "404",
        })
    }
}

/// One column of a [`PermissionTable`]: a name for the failure message and a credential.
#[derive(Clone)]
pub struct Caller {
    name: String,
    token: Option<String>,
    headers: Vec<(String, String)>,
}

impl fmt::Debug for Caller {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Caller")
            .field("name", &self.name)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field(
                "headers",
                &self
                    .headers
                    .iter()
                    .map(|(name, _)| name)
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl Caller {
    /// Sends no `Authorization` header.
    #[must_use]
    pub fn anonymous() -> Self {
        Self {
            name: "anonymous".to_owned(),
            token: None,
            headers: Vec::new(),
        }
    }

    /// Sends `token` as a bearer token: a session token or a personal access token.
    #[must_use]
    pub fn bearer(name: impl Into<String>, token: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            token: Some(token.into()),
            headers: Vec::new(),
        }
    }

    /// Adds a header to this caller's requests, for a value that callers must not share, such as
    /// an `idempotency-key`.
    #[must_use]
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }
}

#[derive(Clone, Debug)]
struct Row<const CALLERS: usize> {
    method: String,
    path: String,
    expected: [Access; CALLERS],
}

impl<const CALLERS: usize> Row<CALLERS> {
    fn label(&self) -> String {
        format!("{} {}", self.method.to_uppercase(), self.path)
    }

    fn matches(&self, operation: &Operation) -> bool {
        self.method == operation.method && self.path == operation.path
    }
}

/// The access each caller has to each documented operation.
///
/// `CALLERS` is the number of columns. Every row has exactly one [`Access`] per caller, so a
/// product without personal tokens or organizations passes fewer callers, and a row that
/// forgets a caller does not compile.
///
/// The probe runs the rows in the order they were added and each row's callers from left to
/// right. Put an operation that deletes a fixture after the ones that read it, and the caller
/// that may delete it last.
#[derive(Clone, Debug)]
pub struct PermissionTable<const CALLERS: usize> {
    callers: [Caller; CALLERS],
    rows: Vec<Row<CALLERS>>,
    exclusions: Vec<RouteExclusion>,
}

impl<const CALLERS: usize> PermissionTable<CALLERS> {
    /// Starts a table with these columns.
    #[must_use]
    pub const fn new(callers: [Caller; CALLERS]) -> Self {
        Self {
            callers,
            rows: Vec::new(),
            exclusions: Vec::new(),
        }
    }

    /// Adds the row of the operation `method path`, with one outcome per caller.
    #[must_use]
    pub fn route(
        mut self,
        method: &str,
        path: impl Into<String>,
        expected: [Access; CALLERS],
    ) -> Self {
        self.rows.push(Row {
            method: method.to_lowercase(),
            path: path.into(),
            expected,
        });
        self
    }

    /// Leaves `method path` out of the table. The reason is printed on every run.
    #[must_use]
    pub fn exclude(
        mut self,
        method: &str,
        path: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        self.exclusions
            .push(RouteExclusion::new(method, path, reason));
        self
    }
}

/// What a passing permission table covered.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PermissionReport {
    /// Operations whose row matched, as `METHOD /path`, in table order.
    pub probed: Vec<String>,
    /// Operations left out, with their reasons.
    pub excluded: Vec<RouteExclusion>,
}

impl fmt::Display for PermissionReport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            formatter,
            "permission table matched {} operation(s)",
            self.probed.len()
        )?;
        for exclusion in &self.excluded {
            writeln!(
                formatter,
                "excluded {}: {}",
                exclusion.label(),
                exclusion.reason
            )?;
        }
        Ok(())
    }
}

/// Differences between a [`PermissionTable`] and what the routes answered.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PermissionError {
    violations: Vec<String>,
}

impl PermissionError {
    /// Returns the table's own errors first, then one entry per wrong answer in table order.
    #[must_use]
    pub fn violations(&self) -> &[String] {
        &self.violations
    }
}

impl fmt::Display for PermissionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(formatter, "routes do not match the permission table:")?;
        for violation in &self.violations {
            writeln!(formatter, "- {violation}")?;
        }
        Ok(())
    }
}

impl std::error::Error for PermissionError {}

/// Calls every operation in `document` as every caller of `table` and compares the outcome.
///
/// `fixtures` holds the owner's path values and the bodies, the same ones
/// [`check_cross_tenant_denied`](crate::check_cross_tenant_denied) takes. A body that the route
/// accepts is required for an [`Access::Allowed`] on a write, because a 400 does not count.
///
/// ```no_run
/// # async fn product_test(
/// #     router: axum::Router,
/// #     document: serde_json::Value,
/// #     item_id: &str,
/// #     personal_token: String,
/// #     owner_token: String,
/// # ) {
/// use baukit_test::{
///     Access::{Allowed, Forbidden, Unauthenticated},
///     Caller, OperationFixtures, PermissionTable, SecurityTarget, assert_permission_table,
/// };
///
/// let table = PermissionTable::new([
///     Caller::anonymous(),
///     Caller::bearer("personal token without grants", personal_token),
///     Caller::bearer("owner", owner_token),
/// ])
/// .route("get", "/v1/items/{itemId}", [Unauthenticated, Forbidden, Allowed])
/// .route("delete", "/v1/items/{itemId}", [Unauthenticated, Forbidden, Allowed]);
/// let fixtures = OperationFixtures::new().path_value("itemId", item_id);
/// assert_permission_table(&document, &SecurityTarget::router(router), &fixtures, &table).await;
/// # }
/// ```
///
/// # Errors
///
/// Returns [`PermissionError`] with one violation per unreadable document, operation without a
/// row, row or exclusion that names no documented operation, operation with two entries, missing
/// path value, and caller whose outcome differs from the table.
pub async fn check_permission_table<const CALLERS: usize>(
    document: &Value,
    target: &SecurityTarget,
    fixtures: &OperationFixtures,
    table: &PermissionTable<CALLERS>,
) -> Result<PermissionReport, PermissionError> {
    let all = operations(document).map_err(|message| PermissionError {
        violations: vec![message],
    })?;
    let mut violations = Vec::new();
    validate_exclusions(&table.exclusions, &all, &mut violations);
    validate_rows(table, &all, &mut violations);
    let mut probed = Vec::new();
    for row in &table.rows {
        let Some(operation) = all.iter().find(|operation| row.matches(operation)) else {
            continue;
        };
        probed.push(operation.label());
        probe(
            operation,
            row,
            target,
            fixtures,
            &table.callers,
            &mut violations,
        )
        .await;
    }
    if !violations.is_empty() {
        return Err(PermissionError { violations });
    }
    Ok(PermissionReport {
        probed,
        excluded: table.exclusions.clone(),
    })
}

/// Panics listing every difference between the routes and `table`.
///
/// Prints the probed count and every exclusion with its reason.
///
/// # Panics
///
/// Panics with all violations found by [`check_permission_table`].
pub async fn assert_permission_table<const CALLERS: usize>(
    document: &Value,
    target: &SecurityTarget,
    fixtures: &OperationFixtures,
    table: &PermissionTable<CALLERS>,
) -> PermissionReport {
    match check_permission_table(document, target, fixtures, table).await {
        Ok(report) => {
            println!("{report}");
            report
        }
        Err(error) => panic!("{error}"),
    }
}

fn validate_rows<const CALLERS: usize>(
    table: &PermissionTable<CALLERS>,
    all: &[Operation],
    violations: &mut Vec<String>,
) {
    for row in &table.rows {
        if !all.iter().any(|operation| row.matches(operation)) {
            violations.push(format!(
                "{}: the table has a row for an operation that is not documented",
                row.label()
            ));
        }
    }
    for operation in all {
        let rows = table.rows.iter().filter(|row| row.matches(operation));
        let exclusions = table
            .exclusions
            .iter()
            .filter(|exclusion| exclusion.matches(operation));
        match rows.count() + exclusions.count() {
            0 => violations.push(format!(
                "{}: no row in the permission table; add one with .route(method, path, outcomes)",
                operation.label()
            )),
            1 => {}
            entries => violations.push(format!(
                "{}: {entries} entries in the permission table, expected one",
                operation.label()
            )),
        }
    }
}

async fn probe<const CALLERS: usize>(
    operation: &Operation,
    row: &Row<CALLERS>,
    target: &SecurityTarget,
    fixtures: &OperationFixtures,
    callers: &[Caller; CALLERS],
    violations: &mut Vec<String>,
) {
    let label = operation.label();
    let uri = match substitute(&operation.path, &fixtures.path_values(&operation.path)) {
        Ok(uri) => uri,
        Err(message) => {
            violations.push(format!("{label}: {message}"));
            return;
        }
    };
    for (caller, expected) in callers.iter().zip(row.expected) {
        let authorization = caller.token.as_deref().map(bearer).unwrap_or_default();
        let headers = [fixtures.headers(), &caller.headers].concat();
        let request = fixtures
            .request(operation, &uri, &authorization)
            .with_headers(&headers);
        match target.send(request).await {
            Ok(response) if Access::from_status(response.status) == Some(expected) => {}
            Ok(response) => violations.push(format!(
                "{label}: {}: expected {expected}, got status {}",
                caller.name, response.status
            )),
            Err(message) => violations.push(format!(
                "{label}: {}: request failed: {message}",
                caller.name
            )),
        }
    }
}
