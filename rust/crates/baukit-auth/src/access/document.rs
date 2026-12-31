use std::collections::BTreeMap;

use axum::http::Method;
use baukit_openapi::BEARER_AUTH_SCHEME;
use serde_json::{Value, json};
use utoipa::openapi::{
    OpenApi, PathItem, extensions::Extensions, path::Operation, security::SecurityRequirement,
};

use super::{Access, Permission, Route};

const ACCESS_EXTENSION: &str = "x-access";
const ASKS_FIRST_EXTENSION: &str = "x-asks-first";
const SELECTS_EXTENSION: &str = "x-selects";
const SCHEMA_VERSION: u64 = 1;

/// Writes the rules of `routes` into the operations of `document`.
///
/// Each operation gets `x-access` with `public`, `sessionOnly` or `granted`. A granted operation also
/// names its permissions as the scopes of the bearer scheme, in place of its own security
/// requirement. One with [`Access::AsksFirst`] also gets `x-asks-first: true`,
/// and one with [`Access::selects`] `x-selects: true`. An operation without a rule stays as it is, and
/// [`AccessTable::new`](super::AccessTable::new) names it.
pub fn document_access(routes: &[Route], document: &mut OpenApi) {
    for (method, path, access) in routes {
        let operation = document
            .paths
            .paths
            .get_mut(*path)
            .and_then(|item| operation_mut(item, method));
        if let Some(operation) = operation {
            document_rule(*access, operation);
        }
    }
}

fn document_rule(access: Access, operation: &mut Operation) {
    let name = match access {
        Access::Public => "public",
        Access::SessionOnly => "sessionOnly",
        Access::Granted(permissions)
        | Access::AsksFirst(permissions)
        | Access::Selected { permissions, .. } => {
            let scopes = permissions.iter().map(|permission| permission.as_str());
            operation.security = Some(vec![SecurityRequirement::new(BEARER_AUTH_SCHEME, scopes)]);
            "granted"
        }
    };
    let extensions = operation.extensions.get_or_insert_with(Extensions::default);
    extensions.insert(ACCESS_EXTENSION.to_owned(), name.into());
    if access.asks_first() {
        extensions.insert(ASKS_FIRST_EXTENSION.to_owned(), true.into());
    }
    if access.applies_selection() {
        extensions.insert(SELECTS_EXTENSION.to_owned(), true.into());
    }
}

fn operation_mut<'a>(item: &'a mut PathItem, method: &Method) -> Option<&'a mut Operation> {
    match method.as_str() {
        "GET" => item.get.as_mut(),
        "PUT" => item.put.as_mut(),
        "POST" => item.post.as_mut(),
        "DELETE" => item.delete.as_mut(),
        "OPTIONS" => item.options.as_mut(),
        "HEAD" => item.head.as_mut(),
        "PATCH" => item.patch.as_mut(),
        "TRACE" => item.trace.as_mut(),
        "QUERY" => item.query.as_mut(),
        other => item.additional_operations.get_mut(other),
    }
}

/// Returns the content of `permissions.json`: each permission once, sorted by its scope.
///
/// Commit the file and compare it in a test, so that a new permission or a changed default is a
/// change somebody reviews. A permission that is not `<resource>:<action>` is left out, and
/// [`AccessTable::new`](super::AccessTable::new) refuses it. Only an
/// [askable](Permission::askable) permission has the field `askable`, and only one
/// [`within`](Permission::within) an object type has the field `within`.
#[must_use]
pub fn permissions_schema(permissions: impl IntoIterator<Item = Permission>) -> Value {
    let permissions: BTreeMap<_, _> = permissions
        .into_iter()
        .map(|permission| (permission.as_str(), permission))
        .collect();
    let entries: Vec<_> = permissions
        .into_values()
        .filter_map(|permission| {
            let mut entry = json!({
                "scope": permission.as_str(),
                "action": permission.action()?.as_str(),
                "onByDefault": permission.is_on_by_default(),
            });
            if permission.is_askable() {
                entry
                    .as_object_mut()?
                    .insert("askable".to_owned(), true.into());
            }
            if let Some(object_type) = permission.object_type() {
                entry
                    .as_object_mut()?
                    .insert("within".to_owned(), object_type.into());
            }
            Some(entry)
        })
        .collect();
    json!({"version": SCHEMA_VERSION, "permissions": entries})
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTES_READ: Permission = Permission::new("notes:read")
        .on_by_default()
        .within("notebook");
    const NOTES_DELETE: Permission = Permission::new("notes:delete").askable();

    #[test]
    fn operations_carry_their_rule_and_scopes() -> Result<(), serde_json::Error> {
        let own = json!([{"bearerAuth": []}]);
        let mut document: OpenApi = serde_json::from_value(json!({
            "openapi": "3.1.0",
            "info": {"title": "Fixture", "version": "1"},
            "paths": {
                "/notes": {
                    "get": {"responses": {}, "security": own},
                    "post": {"responses": {}, "security": own},
                    "delete": {"responses": {}, "security": own},
                },
                "/me": {"get": {"responses": {}, "security": own}},
                "/hook": {"post": {"responses": {}}},
            },
        }))?;
        document_access(
            &[
                (
                    Method::GET,
                    "/notes",
                    Access::Granted(&[NOTES_READ, NOTES_DELETE]),
                ),
                (Method::DELETE, "/notes", Access::AsksFirst(&[NOTES_DELETE])),
                (Method::GET, "/me", Access::SessionOnly),
                (Method::POST, "/hook", Access::Public),
                (Method::POST, "/not-documented", Access::Public),
            ],
            &mut document,
        );

        let paths = serde_json::to_value(&document)?["paths"].take();
        assert_eq!(
            paths,
            json!({
                "/notes": {
                    "get": {
                        "responses": {},
                        "security": [{"bearerAuth": ["notes:read", "notes:delete"]}],
                        "x-access": "granted",
                    },
                    "post": {"responses": {}, "security": own},
                    "delete": {
                        "responses": {},
                        "security": [{"bearerAuth": ["notes:delete"]}],
                        "x-access": "granted",
                        "x-asks-first": true,
                    },
                },
                "/me": {
                    "get": {"responses": {}, "security": own, "x-access": "sessionOnly"},
                },
                "/hook": {"post": {"responses": {}, "x-access": "public"}},
            })
        );
        Ok(())
    }

    #[test]
    fn the_schema_lists_each_permission_once_in_order() {
        assert_eq!(
            permissions_schema([NOTES_READ, NOTES_DELETE, NOTES_READ]),
            json!({
                "version": 1,
                "permissions": [
                    {
                        "scope": "notes:delete",
                        "action": "delete",
                        "onByDefault": false,
                        "askable": true,
                    },
                    {
                        "scope": "notes:read",
                        "action": "read",
                        "onByDefault": true,
                        "within": "notebook",
                    },
                ],
            })
        );
    }
}
