use std::{collections::BTreeMap, sync::Arc};

use axum::http::Method;
use thiserror::Error;
use utoipa::openapi::OpenApi;

use super::{Action, Permission};

/// Who may use a route.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    /// Anyone, also without a credential: health checks, public pages, signed webhooks.
    Public,
    /// Only the user's own session. No API token and no agent, whatever it was granted.
    SessionOnly,
    /// A session, or an agent that holds every one of these permissions.
    Granted(&'static [Permission]),
    /// Like [`Self::Granted`], and the handler stores a
    /// [pending action](crate::pending_action) when [`Caller::asks_first`](super::Caller::asks_first)
    /// says so. At least one of the permissions is [`askable`](Permission::askable).
    AsksFirst(&'static [Permission]),
}

impl Access {
    /// Returns the permissions that an agent needs, or `None` when no permission lets one in or keeps
    /// one out.
    #[must_use]
    pub const fn needed(self) -> Option<&'static [Permission]> {
        match self {
            Self::Public | Self::SessionOnly => None,
            Self::Granted(permissions) | Self::AsksFirst(permissions) => Some(permissions),
        }
    }
}

/// The rule of one route: its method, its full path as the router matches it, and who may use it.
pub type Route = (Method, &'static str, Access);

/// An access table that must not serve requests.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum AccessTableError {
    /// A permission is not `<resource>:<action>`.
    #[error(
        "{method} {path} needs {permission:?}, which is not <resource>:<read|write|delete|send|spend|fetch>"
    )]
    InvalidPermission {
        /// The method of the rule.
        method: Method,
        /// The path of the rule.
        path: &'static str,
        /// The text that is no permission.
        permission: &'static str,
    },
    /// A permission that does more than read is marked as on by default.
    #[error("{method} {path} needs {permission}, and only a read permission may be on by default")]
    OnByDefault {
        /// The method of the rule.
        method: Method,
        /// The path of the rule.
        path: &'static str,
        /// The permission with the mark.
        permission: &'static str,
    },
    /// A permission that the user cannot be asked about is marked as askable, or no permission of a
    /// [`Access::AsksFirst`] rule is.
    #[error("{method} {path} needs {permission}, for which nobody can be asked first")]
    NotAskable {
        /// The method of the rule.
        method: Method,
        /// The path of the rule.
        path: &'static str,
        /// The permission with the wrong mark, or the first one of the rule.
        permission: &'static str,
    },
    /// A [`Access::Granted`] or [`Access::AsksFirst`] rule lists no permission, which would let every agent in.
    #[error("{method} {path} is granted without a permission")]
    NoPermission {
        /// The method of the rule.
        method: Method,
        /// The path of the rule.
        path: &'static str,
    },
    /// Two rules name the same route.
    #[error("{method} {path} has two access rules")]
    DuplicateRoute {
        /// The method of the rules.
        method: Method,
        /// The path of the rules.
        path: &'static str,
    },
    /// Operations of the OpenAPI document have no rule, each as `METHOD /path`.
    #[error("operations without an access rule: {}", .0.join(", "))]
    Undeclared(Vec<String>),
}

/// The access rules of every route, checked once at start.
#[derive(Clone, Debug)]
pub struct AccessTable(Arc<BTreeMap<&'static str, Vec<(Method, Access)>>>);

impl AccessTable {
    /// Checks the rules and compares them with the OpenAPI document of the service.
    ///
    /// A rule may name a route that the document leaves out, such as a health check or a webhook.
    /// `GET` also covers `HEAD`.
    ///
    /// # Errors
    ///
    /// Returns the first [`AccessTableError`] in the rules, or [`AccessTableError::Undeclared`] with
    /// every operation of the document that has no rule.
    pub fn new(routes: &[Route], document: &OpenApi) -> Result<Self, AccessTableError> {
        let mut rules = BTreeMap::<_, Vec<_>>::new();
        for (method, path, access) in routes {
            check_permissions(method, path, access)?;
            let methods = rules.entry(*path).or_default();
            if methods.iter().any(|(declared, _)| declared == method) {
                return Err(AccessTableError::DuplicateRoute {
                    method: method.clone(),
                    path,
                });
            }
            methods.push((method.clone(), *access));
        }
        let table = Self(Arc::new(rules));
        let undeclared: Vec<_> = baukit_openapi::operations(document)
            .into_iter()
            .filter(|(method, path)| table.rule(method, path).is_none())
            .map(|(method, path)| format!("{method} {path}"))
            .collect();
        if undeclared.is_empty() {
            Ok(table)
        } else {
            Err(AccessTableError::Undeclared(undeclared))
        }
    }

    /// Returns every rule, sorted by path.
    pub fn rules(&self) -> impl Iterator<Item = (&Method, &'static str, Access)> {
        self.0.iter().flat_map(|(path, methods)| {
            methods
                .iter()
                .map(|(method, access)| (method, *path, *access))
        })
    }

    /// Returns the permissions that the rules name. One that several rules need appears several times.
    pub fn permissions(&self) -> impl Iterator<Item = Permission> {
        self.rules()
            .filter_map(|(_, _, access)| access.needed())
            .flatten()
            .copied()
    }

    /// Returns the rule of a route, or `None` when the table has none, so refuse the request then.
    ///
    /// `path` is the path as the router matches it, such as `/v1/notes/{id}`, with the prefix of a nested
    /// router. Take it from [`MatchedPath`](axum::extract::MatchedPath), not from the URI. `HEAD` has the
    /// rule of `GET` when it has none of its own.
    ///
    /// ```
    /// use axum::http::Method;
    /// use baukit_auth::access::{Access, AccessTable, Permission};
    ///
    /// fn needs_write_check(table: &AccessTable, method: &Method, matched_path: &str) -> bool {
    ///     const NOTES_WRITE: Permission = Permission::new("notes:write");
    ///     table
    ///         .rule(method, matched_path)
    ///         .and_then(Access::needed)
    ///         .is_none_or(|needed| needed.contains(&NOTES_WRITE))
    /// }
    /// ```
    #[must_use]
    pub fn rule(&self, method: &Method, path: &str) -> Option<Access> {
        let methods = self.0.get(path)?;
        let declared = |wanted: &Method| {
            methods
                .iter()
                .find(|(method, _)| method == wanted)
                .map(|(_, access)| *access)
        };
        declared(method).or_else(|| {
            (method == Method::HEAD)
                .then(|| declared(&Method::GET))
                .flatten()
        })
    }
}

fn check_permissions(
    method: &Method,
    path: &'static str,
    access: &Access,
) -> Result<(), AccessTableError> {
    let Some(permissions) = access.needed() else {
        return Ok(());
    };
    let Some(first) = permissions.first() else {
        return Err(AccessTableError::NoPermission {
            method: method.clone(),
            path,
        });
    };
    let not_askable = |permission: &Permission| AccessTableError::NotAskable {
        method: method.clone(),
        path,
        permission: permission.as_str(),
    };
    if matches!(access, Access::AsksFirst(_))
        && !permissions.iter().any(|permission| permission.is_askable())
    {
        return Err(not_askable(first));
    }
    for permission in permissions {
        let action = permission
            .action()
            .ok_or_else(|| AccessTableError::InvalidPermission {
                method: method.clone(),
                path,
                permission: permission.as_str(),
            })?;
        if permission.is_on_by_default() && action != Action::Read {
            return Err(AccessTableError::OnByDefault {
                method: method.clone(),
                path,
                permission: permission.as_str(),
            });
        }
        if permission.is_askable() && !action.can_ask_first() {
            return Err(not_askable(permission));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const NOTES_READ: Permission = Permission::new("notes:read");
    const READ: Access = Access::Granted(&[NOTES_READ]);

    fn document(paths: &serde_json::Value) -> OpenApi {
        serde_json::from_value(json!({
            "openapi": "3.1.0",
            "info": {"title": "Fixture", "version": "1"},
            "paths": paths,
        }))
        .expect("document")
    }

    fn error(routes: &[Route], document: &OpenApi) -> AccessTableError {
        AccessTable::new(routes, document).expect_err("table must be refused")
    }

    #[test]
    fn an_operation_without_a_rule_stops_the_start() {
        let operation = json!({"responses": {}});
        let document = document(&json!({
            "/v1/notes": {"get": operation, "post": operation},
            "/v1/notes/{id}": {"get": operation},
        }));
        let refused = error(&[(Method::GET, "/v1/notes", READ)], &document);
        assert_eq!(
            refused.to_string(),
            "operations without an access rule: POST /v1/notes, GET /v1/notes/{id}"
        );

        AccessTable::new(
            &[
                (Method::GET, "/v1/notes", READ),
                (Method::POST, "/v1/notes", Access::SessionOnly),
                (Method::GET, "/v1/notes/{id}", READ),
                (Method::GET, "/healthz", Access::Public),
            ],
            &document,
        )
        .expect("every operation has a rule");
    }

    #[test]
    fn a_rule_is_found_by_method_and_matched_path_only() {
        const DELETE: Access = Access::Granted(&[Permission::new("notes:delete")]);
        let table = AccessTable::new(
            &[
                (Method::GET, "/v1/notes/{id}", READ),
                (Method::DELETE, "/v1/notes/{id}", DELETE),
                (Method::GET, "/healthz", Access::Public),
                (Method::GET, "/v1/export", READ),
                (Method::HEAD, "/v1/export", Access::SessionOnly),
            ],
            &document(&json!({})),
        )
        .expect("table");
        for (method, path, expected) in [
            (Method::GET, "/v1/notes/{id}", Some(READ)),
            (Method::HEAD, "/v1/notes/{id}", Some(READ)),
            (Method::DELETE, "/v1/notes/{id}", Some(DELETE)),
            (Method::GET, "/healthz", Some(Access::Public)),
            (Method::HEAD, "/v1/export", Some(Access::SessionOnly)),
            (Method::POST, "/v1/notes/{id}", None),
            (Method::GET, "/v1/notes/7", None),
            (Method::GET, "/notes/{id}", None),
            (Method::GET, "/v1/unknown", None),
        ] {
            assert_eq!(table.rule(&method, path), expected, "{method} {path}");
        }
    }

    #[test]
    fn a_rule_that_cannot_hold_stops_the_start() {
        const BROKEN: &[Permission] = &[NOTES_READ, Permission::new("notes:nuke")];
        const NOTES_ASKABLE: &[Permission] = &[NOTES_READ.askable()];
        const NOBODY_ASKS: &[Permission] = &[NOTES_READ];
        const EAGER: &[Permission] = &[
            NOTES_READ.on_by_default(),
            Permission::new("pages:fetch").on_by_default(),
        ];
        let document = document(&json!({}));
        assert_eq!(
            error(
                &[(Method::GET, "/v1/notes", Access::Granted(BROKEN))],
                &document
            ),
            AccessTableError::InvalidPermission {
                method: Method::GET,
                path: "/v1/notes",
                permission: "notes:nuke",
            }
        );
        assert_eq!(
            error(
                &[(Method::GET, "/v1/notes", Access::Granted(EAGER))],
                &document
            ),
            AccessTableError::OnByDefault {
                method: Method::GET,
                path: "/v1/notes",
                permission: "pages:fetch",
            }
        );
        assert_eq!(
            error(
                &[(Method::GET, "/v1/notes", Access::Granted(&[]))],
                &document
            ),
            AccessTableError::NoPermission {
                method: Method::GET,
                path: "/v1/notes",
            }
        );
        for access in [
            Access::Granted(NOTES_ASKABLE),
            Access::AsksFirst(NOTES_ASKABLE),
            Access::AsksFirst(NOBODY_ASKS),
        ] {
            assert_eq!(
                error(&[(Method::GET, "/v1/notes", access)], &document),
                AccessTableError::NotAskable {
                    method: Method::GET,
                    path: "/v1/notes",
                    permission: "notes:read",
                }
            );
        }
        assert_eq!(
            error(
                &[
                    (Method::GET, "/v1/notes", READ),
                    (Method::GET, "/v1/notes", Access::Public),
                ],
                &document,
            ),
            AccessTableError::DuplicateRoute {
                method: Method::GET,
                path: "/v1/notes",
            }
        );
    }
}
