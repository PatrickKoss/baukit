use axum::{
    extract::{MatchedPath, Request, State},
    http::Method,
    middleware::Next,
    response::{IntoResponse, Response},
};

use super::{Access, AccessTable, Caller};
use crate::{
    AuthRejection, Principal, ask_first::MustAskFirst, chosen_objects::SelectionUnsupported,
    client_grant::GrantRequired,
};

/// Lets a request through only when the [`AccessTable`] allows its [`Caller`].
///
/// Add it with `Router::route_layer` to the outermost router, after the last route and inside
/// [`establish_principal`](crate::establish_principal) and CORS. The caller comes from the request
/// extensions when an outer layer put one there, else from the [`Principal`]. The handler finds it in
/// the extensions, with the permissions of the rule in [`Caller::needed`].
///
/// An OAuth client whose stored grant lacks a permission gets `403 grant_required`, because only the
/// user can add it. Every other caller without the right gets `403 permission_denied`. Add
/// [`check_client_grant`](crate::client_grant::check_client_grant) outside this layer to read the
/// grants.
///
/// An agent that has to ask the user before it uses a needed permission gets `403 must_ask_first`,
/// unless the rule is [`Access::AsksFirst`]. There the handler stores the question.
///
/// A credential that the user limited to chosen objects gets `403 selection_unsupported`, unless the
/// rule [`selects`](Access::selects). There the handler filters by
/// [`Caller::selection`](super::Caller::selection).
///
/// A route without a rule answers 403 to everyone, and so does a method that its path does not have.
/// A route that needs a caller answers 401 without one. An unknown path stays 404.
pub async fn enforce_access(
    State(table): State<AccessTable>,
    mut request: Request,
    next: Next,
) -> Response {
    let caller = caller(&request);
    let path = request
        .extensions()
        .get::<MatchedPath>()
        .map(MatchedPath::as_str);
    let rule = path.and_then(|path| table.rule(request.method(), path));
    if let Err(refusal) = decide(rule, caller.as_ref()) {
        if rule.is_none() {
            log_missing_rule(request.method(), path);
        }
        return refusal.into_response();
    }
    if let Some(caller) = caller {
        let needed = rule.and_then(Access::needed).unwrap_or_default();
        request.extensions_mut().insert(caller.with_needed(needed));
    }
    next.run(request).await
}

fn caller(request: &Request) -> Option<Caller> {
    let extensions = request.extensions();
    extensions
        .get::<Caller>()
        .cloned()
        .or_else(|| extensions.get::<Principal>().map(Caller::from_principal))
}

enum Refusal {
    Rejection(AuthRejection),
    GrantRequired(GrantRequired),
    MustAskFirst(MustAskFirst),
    SelectionUnsupported(SelectionUnsupported),
}

impl From<AuthRejection> for Refusal {
    fn from(rejection: AuthRejection) -> Self {
        Self::Rejection(rejection)
    }
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        match self {
            Self::Rejection(rejection) => rejection.into_response(),
            Self::GrantRequired(denial) => denial.into_response(),
            Self::MustAskFirst(denial) => denial.into_response(),
            Self::SelectionUnsupported(denial) => denial.into_response(),
        }
    }
}

fn decide(rule: Option<Access>, caller: Option<&Caller>) -> Result<(), Refusal> {
    let rule = rule.ok_or(AuthRejection::PermissionDenied)?;
    if rule == Access::Public {
        return Ok(());
    }
    let caller = caller.ok_or(AuthRejection::Unauthenticated)?;
    let Some(needed) = rule.needed() else {
        return match rule {
            Access::SessionOnly if !caller.is_session() => {
                Err(AuthRejection::PermissionDenied.into())
            }
            _ => Ok(()),
        };
    };
    if let Some(denial) = caller.grant_required(needed) {
        return Err(Refusal::GrantRequired(denial));
    }
    if !needed.iter().all(|permission| caller.may(*permission)) {
        return Err(AuthRejection::PermissionDenied.into());
    }
    if let Some(denial) = caller.selection_unsupported(needed, rule.applies_selection()) {
        return Err(Refusal::SelectionUnsupported(denial));
    }
    match caller.must_ask_first(needed) {
        Some(denial) if !rule.asks_first() => Err(Refusal::MustAskFirst(denial)),
        _ => Ok(()),
    }
}

fn log_missing_rule(method: &Method, path: Option<&str>) {
    tracing::debug!(%method, path, "the route has no access rule");
}

#[cfg(test)]
mod tests {
    use axum::{
        Extension, Router,
        body::{Body, to_bytes},
        http::StatusCode,
        middleware,
        routing::get,
    };
    use serde_json::json;
    use tower::ServiceExt as _;

    use super::*;
    use crate::access::{Permission, Route};

    const NOTES_READ: Permission = Permission::new("notes:read");
    const PAGES_FETCH: Permission = Permission::new("pages:fetch");
    const NOTES_DELETE: Permission = Permission::new("notes:delete");
    const ROUTES: &[Route] = &[
        (
            Method::GET,
            "/v1/notes/{id}",
            Access::Granted(&[NOTES_READ]),
        ),
        (
            Method::DELETE,
            "/v1/notes/{id}",
            Access::Granted(&[NOTES_DELETE]),
        ),
        (
            Method::GET,
            "/v1/preview",
            Access::Granted(&[NOTES_READ, PAGES_FETCH]),
        ),
        (Method::GET, "/v1/api-tokens", Access::SessionOnly),
        (Method::GET, "/healthz", Access::Public),
    ];

    fn app() -> Router {
        let document = serde_json::from_value(json!({
            "openapi": "3.1.0",
            "info": {"title": "Fixture", "version": "1"},
            "paths": {},
        }))
        .expect("document");
        let table = AccessTable::new(ROUTES, &document).expect("table");
        let ok = || async { "ok" };
        let v1 = Router::new()
            .route("/notes/{id}", get(ok).delete(ok))
            .route("/preview", get(ok))
            .route("/api-tokens", get(ok))
            .route("/forgotten", get(ok));
        Router::new()
            .nest("/v1", v1)
            .route("/healthz", get(ok))
            .route_layer(middleware::from_fn_with_state(table, enforce_access))
    }

    async fn status(method: Method, path: &str, principal: Option<&Principal>) -> StatusCode {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .body(Body::empty())
            .expect("request");
        if let Some(principal) = principal {
            request.extensions_mut().insert(principal.clone());
        }
        app().oneshot(request).await.expect("response").status()
    }

    #[tokio::test]
    async fn each_caller_reaches_only_what_the_table_allows() {
        let session = Principal::new("alice").with_session();
        let agent = |scopes: &[&str]| Principal::new("alice").with_scopes(scopes.iter().copied());
        let reader = agent(&["notes:read"]);
        let everything = agent(&["notes:read", "notes:delete", "pages:fetch"]);
        let unknown = Principal::new("alice");
        let note = "/v1/notes/1";
        for (method, path, caller, expected) in [
            (Method::GET, note, Some(&session), 200),
            (Method::GET, note, Some(&reader), 200),
            (Method::HEAD, note, Some(&reader), 200),
            (Method::GET, note, Some(&unknown), 403),
            (Method::GET, note, None, 401),
            (Method::DELETE, note, Some(&session), 200),
            (Method::DELETE, note, Some(&reader), 403),
            (Method::DELETE, note, Some(&everything), 200),
            (Method::GET, "/v1/preview", Some(&reader), 403),
            (Method::GET, "/v1/preview", Some(&everything), 200),
            (Method::GET, "/v1/api-tokens", Some(&session), 200),
            (Method::GET, "/v1/api-tokens", Some(&everything), 403),
            (Method::GET, "/v1/api-tokens", None, 401),
            (Method::GET, "/healthz", None, 200),
            (Method::GET, "/healthz", Some(&unknown), 200),
            (Method::GET, "/v1/forgotten", Some(&session), 403),
            (Method::GET, "/v1/forgotten", Some(&everything), 403),
            (Method::GET, "/v1/forgotten", None, 403),
            (Method::POST, "/v1/api-tokens", Some(&session), 403),
            (Method::GET, "/v1/nowhere", Some(&session), 404),
        ] {
            assert_eq!(
                status(method.clone(), path, caller).await.as_u16(),
                expected,
                "{method} {path} {caller:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_handler_sees_what_the_matched_rule_needs_and_not_what_the_caller_may() {
        const NEEDED: &str = "/notes/{id}";
        let document = serde_json::from_value(json!({
            "openapi": "3.1.0",
            "info": {"title": "Fixture", "version": "1"},
            "paths": {},
        }))
        .expect("document");
        let table = AccessTable::new(
            &[
                (Method::GET, NEEDED, Access::Granted(&[NOTES_READ])),
                (
                    Method::DELETE,
                    NEEDED,
                    Access::Granted(&[NOTES_DELETE, NOTES_READ]),
                ),
                (Method::POST, NEEDED, Access::SessionOnly),
            ],
            &document,
        )
        .expect("table");
        let needed = |Extension(caller): Extension<Caller>| async move {
            serde_json::to_string(&caller.needed()).expect("JSON")
        };
        let app = Router::new()
            .route(NEEDED, get(needed).delete(needed).post(needed))
            .route_layer(middleware::from_fn_with_state(table, enforce_access));
        let session = Principal::new("alice").with_session();
        let agent =
            Principal::new("alice").with_scopes(["notes:read", "notes:delete", "pages:fetch"]);
        let stale = Caller::from_principal(&agent).with_needed(&[PAGES_FETCH]);
        for (method, caller, expected) in [
            (Method::GET, stale.clone(), r#"["notes:read"]"#),
            (Method::DELETE, stale, r#"["notes:delete","notes:read"]"#),
            (
                Method::POST,
                Caller::from_principal(&session).with_needed(&[PAGES_FETCH]),
                "null",
            ),
        ] {
            let mut request = Request::builder()
                .method(method)
                .uri("/notes/1")
                .body(Body::empty())
                .expect("request");
            request.extensions_mut().insert(caller);
            let response = app.clone().oneshot(request).await.expect("response");
            let body = to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("body");
            assert_eq!(body, expected);
        }
    }

    #[tokio::test]
    async fn an_outer_layer_can_narrow_the_caller_that_the_handler_sees() {
        let document = serde_json::from_value(json!({
            "openapi": "3.1.0",
            "info": {"title": "Fixture", "version": "1"},
            "paths": {},
        }))
        .expect("document");
        let table = AccessTable::new(
            &[(Method::GET, "/notes", Access::Granted(&[NOTES_READ]))],
            &document,
        )
        .expect("table");
        let app = Router::new()
            .route(
                "/notes",
                get(|Extension(caller): Extension<Caller>| async move {
                    caller.may(NOTES_DELETE).to_string()
                }),
            )
            .route_layer(middleware::from_fn_with_state(table, enforce_access));
        let session = Principal::new("alice").with_session();
        let narrowed = Caller::from_principal(&session).with_user_permissions(["notes:read"]);
        for (caller, may_delete) in [(None, "true"), (Some(narrowed), "false")] {
            let mut request = Request::builder()
                .uri("/notes")
                .body(Body::empty())
                .expect("request");
            request.extensions_mut().insert(session.clone());
            if let Some(caller) = caller {
                request.extensions_mut().insert(caller);
            }
            let response = app.clone().oneshot(request).await.expect("response");
            assert_eq!(response.status(), StatusCode::OK);
            let body = to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("body");
            assert_eq!(body, may_delete);
        }
    }
}
