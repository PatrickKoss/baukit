#!/usr/bin/env python3
"""Reconcile selected development realm fields through the Keycloak Admin API."""

from __future__ import annotations

import argparse
import json
import os
import secrets
import shutil
import sys
from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path
from typing import Any, NoReturn
from urllib.error import HTTPError, URLError
from urllib.parse import quote, urlencode
from urllib.request import Request, urlopen

import keycloak_policy
from process_runner import run_process

SCOPE_REALM_FIELDS = {
    "clientScopes",
    "defaultDefaultClientScopes",
    "defaultOptionalClientScopes",
}
REALM_SCOPE_BINDINGS = (
    ("defaultDefaultClientScopes", "default-default-client-scopes"),
    ("defaultOptionalClientScopes", "default-optional-client-scopes"),
)
CLIENT_SCOPE_BINDINGS = (
    ("defaultClientScopes", "default-client-scopes"),
    ("optionalClientScopes", "optional-client-scopes"),
)

SMTP_ALLOWED_KEYS = {"host", "port", "from", "fromDisplayName", "replyTo", "ssl", "starttls"}
SMTP_FLAG_VALUES = {"true", "false"}

RECONCILABLE_REALM_FIELDS = SCOPE_REALM_FIELDS | {
    "smtpServer",
    "displayName",
    "enabled",
    "sslRequired",
    "registrationAllowed",
    "loginWithEmailAllowed",
    "verifyEmail",
    "resetPasswordAllowed",
    "loginTheme",
    "emailTheme",
    "internationalizationEnabled",
    "supportedLocales",
    "defaultLocale",
    "passwordPolicy",
    "bruteForceProtected",
    "permanentLockout",
    "failureFactor",
    "waitIncrementSeconds",
    "minimumQuickLoginWaitSeconds",
    "quickLoginCheckMilliSeconds",
    "maxFailureWaitSeconds",
    "maxDeltaTimeSeconds",
    "accessTokenLifespan",
    "revokeRefreshToken",
    "refreshTokenMaxReuse",
    "offlineSessionIdleTimeout",
    "offlineSessionMaxLifespanEnabled",
    "offlineSessionMaxLifespan",
}


DEFAULT_KEYCLOAK_URL = "http://localhost:{{ context.keycloak_host_port }}"


class ReconcileError(RuntimeError):
    pass


class AuthenticationError(ReconcileError):
    pass


def fail(message: str) -> NoReturn:
    raise ReconcileError(message)


def validate_client_selection(client: object) -> None:
    if not isinstance(client, dict) or not isinstance(client.get("clientId"), str):
        fail("each reconciliation client must have a string clientId")
    for field in ("exactRedirectUris", "exactProtocolMappers"):
        if field in client and not isinstance(client[field], bool):
            fail(f"reconciliation {field} must be a boolean")
    for field in ("activeOrigins", "activeRedirectUris"):
        if not isinstance(client.get(field), list) or not all(
            isinstance(value, str) for value in client[field]
        ):
            fail(f"reconciliation client {field} must be a string array")


def load_reconcile_config(path: Path) -> dict[str, Any]:
    config = keycloak_policy.load_json(path)
    if config.get("environmentClass") != "development":
        fail("reconciliation config environmentClass must be 'development'")
    realm_fields = config.get("realmFields")
    if not isinstance(realm_fields, list) or not all(
        isinstance(field, str) for field in realm_fields
    ):
        fail("reconciliation config realmFields must be a string array")
    unsupported = sorted(set(realm_fields) - RECONCILABLE_REALM_FIELDS)
    if unsupported:
        fail(f"reconciliation config selects unsupported realm fields: {', '.join(unsupported)}")
    for collection in ("clients", "users"):
        if not isinstance(config.get(collection), list):
            fail(f"reconciliation config {collection} must be an array")
    for client in config["clients"]:
        validate_client_selection(client)
    if not all(isinstance(username, str) and username for username in config["users"]):
        fail("reconciliation config users must contain non-empty usernames")
    roles = config.get("serviceAccountRoles", {})
    if not isinstance(roles, dict) or not all(
        isinstance(client, str)
        and client
        and isinstance(names, list)
        and names
        and all(isinstance(name, str) and name for name in names)
        for client, names in roles.items()
    ):
        fail("reconciliation serviceAccountRoles must map client ids to non-empty role arrays")
    return config


def values_by_key(values: object, key: str, label: str) -> dict[str, dict[str, Any]]:
    if not isinstance(values, list):
        fail(f"realm {label} must be an array")
    indexed: dict[str, dict[str, Any]] = {}
    for value in values:
        if not isinstance(value, dict) or not isinstance(value.get(key), str):
            fail(f"each realm {label} entry must have a string {key}")
        identity = value[key]
        if identity in indexed:
            fail(f"realm has duplicate {label} {identity!r}")
        indexed[identity] = value
    return indexed


def merge_unique(*collections: object) -> list[Any]:
    merged: list[Any] = []
    for collection in collections:
        if not isinstance(collection, list):
            continue
        for value in collection:
            if value not in merged:
                merged.append(value)
    return merged


def parse_client_value(value: str) -> tuple[str, str]:
    client_id, separator, setting = value.partition("=")
    if not separator or not client_id or not setting:
        fail("client URL overrides must use CLIENT_ID=URI")
    return client_id, setting


def apply_client_overrides(
    config: dict[str, Any], origins: list[str], redirects: list[str]
) -> None:
    selected = {client["clientId"]: client for client in config["clients"]}
    for raw_value, field in (
        *((value, "activeOrigins") for value in origins),
        *((value, "activeRedirectUris") for value in redirects),
    ):
        client_id, value = parse_client_value(raw_value)
        if client_id not in selected:
            fail(f"client URL override names unselected client {client_id!r}")
        selected[client_id][field] = merge_unique(selected[client_id][field], [value])


def validate_smtp_server(smtp: Any) -> None:
    if not isinstance(smtp, dict):
        fail("selected realm field 'smtpServer' must be an object")
    unsupported = sorted(set(smtp) - SMTP_ALLOWED_KEYS)
    if unsupported:
        fail(
            "smtpServer may only hold secret-free settings, "
            f"rejected keys: {', '.join(unsupported)}"
        )
    for key in ("host", "port", "from"):
        if not isinstance(smtp.get(key), str) or not smtp[key]:
            fail(f"smtpServer {key} must be a non-empty string")
    for key in ("ssl", "starttls"):
        if key in smtp and smtp[key] not in SMTP_FLAG_VALUES:
            fail(f"smtpServer {key} must be 'true' or 'false'")


def validate_realm_fields(realm: dict[str, Any], realm_fields: list[str]) -> None:
    if "smtpServer" in realm_fields:
        validate_smtp_server(realm.get("smtpServer"))
    for field in realm_fields:
        if field in SCOPE_REALM_FIELDS and field not in realm:
            fail(f"selected realm field {field!r} is absent from the realm file")
    if "clientScopes" in realm_fields:
        values_by_key(realm["clientScopes"], "name", "clientScopes")
    for field, _ in REALM_SCOPE_BINDINGS:
        if field in realm_fields:
            scope_names(realm[field], field)


def validate_inputs(
    realm: dict[str, Any],
    policy: dict[str, Any],
    config: dict[str, Any],
) -> None:
    validate_realm_fields(realm, config.get("realmFields", []))
    desired_clients = values_by_key(realm.get("clients"), "clientId", "clients")
    candidate = json.loads(json.dumps(realm))
    candidate_clients = values_by_key(candidate.get("clients"), "clientId", "clients")
    for selection in config["clients"]:
        client_id = selection["clientId"]
        desired = desired_clients.get(client_id)
        if desired is None:
            fail(f"selected client {client_id!r} is absent from the realm file")
        for field, _ in CLIENT_SCOPE_BINDINGS:
            if field in desired:
                scope_names(desired[field], field)
        candidate_client = candidate_clients[client_id]
        candidate_client["webOrigins"] = merge_unique(
            candidate_client.get("webOrigins"), selection["activeOrigins"]
        )
        candidate_client["redirectUris"] = merge_unique(
            candidate_client.get("redirectUris"), selection["activeRedirectUris"]
        )
    desired_users = values_by_key(realm.get("users"), "username", "users")
    for username in config["users"]:
        if username not in desired_users:
            fail(f"selected user {username!r} is absent from the realm file")
    if config.get("serviceAccountRoles", {}) != policy.get("serviceAccountRoles", {}):
        fail("reconciliation service-account roles must match policy")
    failures = keycloak_policy.validate_realm(candidate, policy, "development")
    if failures:
        fail("realm or active client URL violates policy: " + "; ".join(failures))


def scope_names(value: object, field: str) -> list[str]:
    if not isinstance(value, list) or not all(isinstance(name, str) and name for name in value):
        fail(f"{field} must be an array of non-empty strings")
    return value


def merge_protocol_mappers(existing: object, desired: object) -> list[dict[str, object]]:
    mappers = values_by_key(existing, "name", "protocolMappers")
    for name, mapper in values_by_key(desired, "name", "protocolMappers").items():
        current = mappers.get(name, {})
        mappers[name] = {
            **current,
            **{field: value for field, value in mapper.items() if field != "id"},
        }
        if isinstance(mapper.get("config"), dict):
            mappers[name]["config"] = {**current.get("config", {}), **mapper["config"]}
    return list(mappers.values())


def replace_protocol_mappers(existing: object, desired: object) -> list[dict[str, object]]:
    current = values_by_key(existing, "name", "protocolMappers")
    selected = []
    for name, mapper in values_by_key(desired, "name", "protocolMappers").items():
        config = mapper.get("config", {})
        if not isinstance(config, dict):
            fail("protocol mapper config must be an object")
        selected.append(
            {
                **current.get(name, {}),
                **{field: value for field, value in mapper.items() if field != "id"},
                "config": dict(config),
            }
        )
    return selected


class KeycloakApi:
    def __init__(self, base_url: str, token: str | None = None):
        self.base_url = base_url.rstrip("/")
        self.token = token

    def request(
        self,
        method: str,
        path: str,
        payload: object | None = None,
        query: dict[str, str] | None = None,
        form: dict[str, str] | None = None,
    ) -> Any:
        url = f"{self.base_url}{path}"
        if query:
            url = f"{url}?{urlencode(query)}"
        headers: dict[str, str] = {"Accept": "application/json"}
        data = None
        if payload is not None:
            headers["Content-Type"] = "application/json"
            data = json.dumps(payload, separators=(",", ":")).encode()
        elif form is not None:
            headers["Content-Type"] = "application/x-www-form-urlencoded"
            data = urlencode(form).encode()
        if self.token:
            headers["Authorization"] = f"Bearer {self.token}"
        request = Request(url, data=data, headers=headers, method=method)
        try:
            with urlopen(request, timeout=15) as response:
                body = response.read()
        except HTTPError as error:
            raise ReconcileError(f"Keycloak {method} {path} returned HTTP {error.code}") from None
        except (URLError, TimeoutError) as error:
            reason = getattr(error, "reason", type(error).__name__)
            raise ReconcileError(f"Keycloak {method} {path} failed: {reason}") from None
        if not body:
            return None
        try:
            return json.loads(body)
        except json.JSONDecodeError:
            raise ReconcileError(f"Keycloak {method} {path} returned invalid JSON") from None

    def authenticate(self, username: str, password: str) -> str:
        try:
            response = self.request(
                "POST",
                "/realms/master/protocol/openid-connect/token",
                form={
                    "client_id": "admin-cli",
                    "grant_type": "password",
                    "username": username,
                    "password": password,
                },
            )
        except ReconcileError as error:
            raise AuthenticationError("configured Keycloak administrator is unavailable") from error
        token = response.get("access_token") if isinstance(response, dict) else None
        if not isinstance(token, str) or not token:
            raise AuthenticationError("Keycloak administrator response omitted an access token")
        return token

    def realm(self, realm: str) -> dict[str, Any]:
        return self.request("GET", f"/admin/realms/{quote(realm, safe='')}")

    def update_realm(self, realm: str, value: dict[str, Any]) -> None:
        self.request("PUT", f"/admin/realms/{quote(realm, safe='')}", payload=value)

    def find(self, realm: str, collection: str, key: str, value: str) -> list[dict[str, Any]]:
        response = self.request(
            "GET",
            f"/admin/realms/{quote(realm, safe='')}/{collection}",
            query={key: value, "exact": "true"},
        )
        if not isinstance(response, list) or not all(isinstance(item, dict) for item in response):
            fail(f"Keycloak returned invalid {collection} search data")
        return [item for item in response if item.get(key) == value]

    def get(self, realm: str, collection: str, identity: str) -> dict[str, Any]:
        response = self.request(
            "GET",
            f"/admin/realms/{quote(realm, safe='')}/{collection}/{quote(identity, safe='')}",
        )
        if not isinstance(response, dict):
            fail(f"Keycloak returned invalid {collection} data")
        return response

    def create(self, realm: str, collection: str, value: dict[str, Any]) -> None:
        self.request("POST", f"/admin/realms/{quote(realm, safe='')}/{collection}", payload=value)

    def update(self, realm: str, collection: str, identity: str, value: dict[str, Any]) -> None:
        self.request(
            "PUT",
            f"/admin/realms/{quote(realm, safe='')}/{collection}/{quote(identity, safe='')}",
            payload=value,
        )

    def delete(self, realm: str, collection: str, identity: str) -> None:
        self.request(
            "DELETE",
            f"/admin/realms/{quote(realm, safe='')}/{collection}/{quote(identity, safe='')}",
        )

    def scope_bindings(
        self, realm: str, collection: str, client: str | None = None
    ) -> list[dict[str, object]]:
        prefix = f"/admin/realms/{quote(realm, safe='')}"
        if client is not None:
            prefix += f"/clients/{quote(client, safe='')}"
        response = self.request("GET", f"{prefix}/{collection}")
        if not isinstance(response, list) or not all(isinstance(scope, dict) for scope in response):
            fail("Keycloak returned invalid client scope bindings")
        return response

    def scope_mappers(self, realm: str, scope: str) -> list[dict[str, Any]]:
        response = self.request(
            "GET",
            realm_path(realm, "client-scopes", scope, "protocol-mappers", "models"),
        )
        if not isinstance(response, list):
            fail("Keycloak returned invalid scope mapper data")
        return response

    def create_scope_mapper(self, realm: str, scope: str, mapper: dict[str, Any]) -> None:
        self.create(realm, f"client-scopes/{quote(scope, safe='')}/protocol-mappers/models", mapper)

    def update_scope_mapper(
        self, realm: str, scope: str, identity: str, mapper: dict[str, Any]
    ) -> None:
        self.update(
            realm,
            f"client-scopes/{quote(scope, safe='')}/protocol-mappers/models",
            identity,
            mapper,
        )

    def add_scope_binding(
        self, realm: str, collection: str, scope: str, client: str | None = None
    ) -> None:
        prefix = f"/admin/realms/{quote(realm, safe='')}"
        if client is not None:
            prefix += f"/clients/{quote(client, safe='')}"
        self.request("PUT", f"{prefix}/{collection}/{quote(scope, safe='')}")

    def remove_scope_binding(
        self, realm: str, collection: str, scope: str, client: str | None = None
    ) -> None:
        prefix = f"/admin/realms/{quote(realm, safe='')}"
        if client is not None:
            prefix += f"/clients/{quote(client, safe='')}"
        self.request("DELETE", f"{prefix}/{collection}/{quote(scope, safe='')}")

    def reset_password(self, realm: str, user_id: str, credential: dict[str, Any]) -> None:
        self.request(
            "PUT",
            f"/admin/realms/{quote(realm, safe='')}/users/{quote(user_id, safe='')}/reset-password",
            payload=credential,
        )

    def service_account(self, realm: str, client_id: str) -> dict[str, Any]:
        response = self.request(
            "GET",
            realm_path(realm, "clients", client_id, "service-account-user"),
        )
        if not isinstance(response, dict) or not isinstance(response.get("id"), str):
            fail("Keycloak returned invalid service account data")
        return response

    def client_role(self, realm: str, client_id: str, role: str) -> dict[str, Any]:
        response = self.request(
            "GET",
            realm_path(realm, "clients", client_id, "roles", role),
        )
        if not isinstance(response, dict):
            fail("Keycloak returned invalid client role data")
        return response

    def user_client_roles(self, realm: str, user_id: str, client_id: str) -> list[dict[str, Any]]:
        response = self.request(
            "GET",
            realm_path(realm, "users", user_id, "role-mappings", "clients", client_id),
        )
        if not isinstance(response, list):
            fail("Keycloak returned invalid service account role data")
        return response

    def add_user_client_roles(
        self, realm: str, user_id: str, client_id: str, roles: list[dict[str, Any]]
    ) -> None:
        self.request(
            "POST",
            realm_path(realm, "users", user_id, "role-mappings", "clients", client_id),
            payload=roles,
        )

    def realm_role(self, realm: str, role_name: str) -> dict[str, Any]:
        response = self.request(
            "GET",
            f"/admin/realms/{quote(realm, safe='')}/roles/{quote(role_name, safe='')}",
        )
        if not isinstance(response, dict):
            fail("Keycloak returned invalid role data")
        return response

    def user_realm_roles(self, realm: str, user_id: str) -> list[dict[str, Any]]:
        response = self.request(
            "GET",
            realm_path(realm, "users", user_id, "role-mappings", "realm"),
        )
        if not isinstance(response, list):
            fail("Keycloak returned invalid user role data")
        return response

    def add_user_realm_roles(self, realm: str, user_id: str, roles: list[dict[str, Any]]) -> None:
        self.request(
            "POST",
            realm_path(realm, "users", user_id, "role-mappings", "realm"),
            payload=roles,
        )


class RealmReconciler:
    def __init__(self, api: KeycloakApi):
        self.api = api

    def reconcile(
        self,
        desired: dict[str, Any],
        config: dict[str, Any],
        reset_passwords: set[str],
    ) -> None:
        realm_name = desired.get("realm")
        if not isinstance(realm_name, str) or not realm_name:
            fail("realm file must contain a non-empty realm name")
        desired_clients = values_by_key(desired.get("clients"), "clientId", "clients")
        desired_users = values_by_key(desired.get("users"), "username", "users")
        if "clientScopes" in config["realmFields"]:
            scopes = values_by_key(desired.get("clientScopes"), "name", "clientScopes")
            for scope in scopes.values():
                self.reconcile_scope(realm_name, scope)
        self.reconcile_realm(realm_name, desired, config["realmFields"])
        self.reconcile_scope_bindings(
            realm_name,
            {
                collection: scope_names(desired.get(field), field)
                for field, collection in REALM_SCOPE_BINDINGS
                if field in config["realmFields"]
            },
        )
        for selection in config["clients"]:
            self.reconcile_client(realm_name, desired_clients[selection["clientId"]], selection)
            client = desired_clients[selection["clientId"]]
            if "defaultClientScopes" in client or "optionalClientScopes" in client:
                matches = self.api.find(realm_name, "clients", "clientId", client["clientId"])
                if len(matches) != 1 or not isinstance(matches[0].get("id"), str):
                    fail("client scope binding requires a unique client")
                self.reconcile_scope_bindings(
                    realm_name,
                    {
                        collection: scope_names(client.get(field, []), field)
                        for field, collection in CLIENT_SCOPE_BINDINGS
                    },
                    matches[0]["id"],
                )
        for client_id, roles in config.get("serviceAccountRoles", {}).items():
            self.reconcile_service_account_roles(realm_name, client_id, roles)
        for username in config["users"]:
            self.reconcile_user(
                realm_name,
                desired_users[username],
                username in reset_passwords,
            )

    def reconcile_scope(self, realm: str, desired: dict[str, object]) -> None:
        name = desired["name"]
        if not isinstance(name, str):
            fail("client scope name must be a string")
        matches = self.api.find(realm, "client-scopes", "name", name)
        if not matches:
            created = {field: value for field, value in desired.items() if field != "id"}
            if "protocolMappers" in created:
                created["protocolMappers"] = merge_protocol_mappers([], created["protocolMappers"])
            self.api.create(realm, "client-scopes", created)
            return
        if len(matches) != 1 or not isinstance(matches[0].get("id"), str):
            fail("client scope reconciliation requires a unique scope")
        identity = matches[0]["id"]
        existing = self.api.get(realm, "client-scopes", identity)
        existing.pop("protocolMappers", None)
        merged = dict(existing)
        for field, value in desired.items():
            if field in ("id", "protocolMappers"):
                continue
            if field == "attributes" and isinstance(value, dict):
                merged[field] = {**existing.get(field, {}), **value}
            else:
                merged[field] = value
        if merged != existing:
            self.api.update(realm, "client-scopes", identity, merged)
        if "protocolMappers" in desired:
            self.reconcile_scope_mappers(realm, identity, desired["protocolMappers"])

    def reconcile_scope_mappers(self, realm: str, scope: str, desired: object) -> None:
        existing = values_by_key(self.api.scope_mappers(realm, scope), "name", "protocolMappers")
        for mapper in merge_protocol_mappers([], desired):
            current = existing.get(mapper["name"])
            if current is None:
                self.api.create_scope_mapper(realm, scope, mapper)
                continue
            identity = current.get("id")
            if not isinstance(identity, str) or not identity:
                fail("Keycloak scope mapper has no id")
            merged = merge_protocol_mappers([current], [mapper])[0]
            if merged != current:
                self.api.update_scope_mapper(realm, scope, identity, merged)

    def reconcile_scope_bindings(
        self, realm: str, desired: dict[str, list[str]], client: str | None = None
    ) -> None:
        """Makes each binding collection hold exactly its desired scopes.

        Removals run before additions, so a scope moves between default and optional.
        """
        existing = {
            collection: self.api.scope_bindings(realm, collection, client) for collection in desired
        }
        for collection, bound in existing.items():
            for scope in bound:
                if scope.get("name") in desired[collection]:
                    continue
                identity = scope.get("id")
                if not isinstance(identity, str) or not identity:
                    fail("Keycloak client scope binding has no id")
                self.api.remove_scope_binding(realm, collection, identity, client)
        for collection, names in desired.items():
            bound_names = {scope.get("name") for scope in existing[collection]}
            for name in names:
                if name in bound_names:
                    continue
                matches = self.api.find(realm, "client-scopes", "name", name)
                if len(matches) != 1 or not isinstance(matches[0].get("id"), str):
                    fail(f"client scope {name!r} is absent or ambiguous")
                self.api.add_scope_binding(realm, collection, matches[0]["id"], client)

    def reconcile_service_account_roles(self, realm: str, client_id: str, roles: list[str]) -> None:
        clients = self.api.find(realm, "clients", "clientId", client_id)
        managers = self.api.find(realm, "clients", "clientId", "realm-management")
        if len(clients) != 1 or len(managers) != 1:
            fail("service account role mapping needs backend and realm-management clients")
        account = self.api.service_account(realm, clients[0]["id"])
        manager_id = managers[0]["id"]
        existing = {
            role.get("name")
            for role in self.api.user_client_roles(realm, account["id"], manager_id)
        }
        missing = [
            self.api.client_role(realm, manager_id, role) for role in roles if role not in existing
        ]
        if missing:
            self.api.add_user_client_roles(realm, account["id"], manager_id, missing)

    def reconcile_realm(self, realm_name: str, desired: dict[str, Any], fields: list[str]) -> None:
        existing = self.api.realm(realm_name)
        merged = dict(existing)
        for field in fields:
            if field in SCOPE_REALM_FIELDS:
                continue
            if field not in desired:
                fail(f"selected realm field {field!r} is absent from the realm file")
            merged[field] = desired[field]
        if merged != existing:
            self.api.update_realm(realm_name, merged)

    def reconcile_client(
        self,
        realm_name: str,
        desired: dict[str, Any],
        selection: dict[str, Any],
    ) -> None:
        client_id = desired["clientId"]
        matches = self.api.find(realm_name, "clients", "clientId", client_id)
        if not matches:
            created = dict(desired)
            created["webOrigins"] = merge_unique(
                desired.get("webOrigins"), selection["activeOrigins"]
            )
            created["redirectUris"] = merge_unique(
                desired.get("redirectUris"), selection["activeRedirectUris"]
            )
            self.api.create(realm_name, "clients", created)
            return
        identity = matches[0].get("id")
        if not isinstance(identity, str):
            fail(f"Keycloak client {client_id!r} has no id")
        existing = self.api.get(realm_name, "clients", identity)
        existing.pop("secret", None)
        merged = dict(existing)
        for key, value in desired.items():
            if key == "protocolMappers":
                merge = (
                    replace_protocol_mappers
                    if selection.get("exactProtocolMappers", False)
                    else merge_protocol_mappers
                )
                merged[key] = merge(existing.get(key, []), value)
            elif key == "attributes" and isinstance(value, dict):
                merged[key] = {**existing.get(key, {}), **value}
            elif key not in (
                "id",
                "secret",
                "webOrigins",
                "redirectUris",
                "defaultClientScopes",
                "optionalClientScopes",
            ):
                merged[key] = value
        merged["webOrigins"] = merge_unique(
            existing.get("webOrigins"), desired.get("webOrigins"), selection["activeOrigins"]
        )
        merged["redirectUris"] = merge_unique(
            existing.get("redirectUris"),
            desired.get("redirectUris"),
            selection["activeRedirectUris"],
        )
        if selection.get("exactRedirectUris", False):
            allowed = merge_unique(desired.get("redirectUris"), selection["activeRedirectUris"])
            merged["redirectUris"] = [uri for uri in merged["redirectUris"] if uri in allowed]
        if merged != existing:
            self.api.update(realm_name, "clients", identity, merged)

    def reconcile_user(
        self, realm_name: str, desired: dict[str, Any], reset_password: bool
    ) -> None:
        username = desired["username"]
        matches = self.api.find(realm_name, "users", "username", username)
        created = not matches
        if created:
            self.api.create(realm_name, "users", dict(desired))
            matches = self.api.find(realm_name, "users", "username", username)
            if not matches:
                fail(f"created Keycloak user {username!r} could not be found")
        identity = matches[0].get("id")
        if not isinstance(identity, str):
            fail(f"Keycloak user {username!r} has no id")
        if not created:
            existing = self.api.get(realm_name, "users", identity)
            merged = dict(existing)
            for key, value in desired.items():
                if key not in ("id", "credentials", "realmRoles"):
                    merged[key] = value
            if merged != existing:
                self.api.update(realm_name, "users", identity, merged)
        if reset_password:
            credentials = desired.get("credentials")
            if not isinstance(credentials, list) or not credentials:
                fail(f"user {username!r} has no credential to reset")
            credential = credentials[0]
            if not isinstance(credential, dict):
                fail(f"user {username!r} has an invalid credential")
            self.api.reset_password(realm_name, identity, credential)
        desired_roles = desired.get("realmRoles", [])
        if not isinstance(desired_roles, list):
            fail(f"user {username!r} realmRoles must be an array")
        existing_roles = {
            role.get("name") for role in self.api.user_realm_roles(realm_name, identity)
        }
        missing_roles = [
            self.api.realm_role(realm_name, role_name)
            for role_name in desired_roles
            if role_name not in existing_roles
        ]
        if missing_roles:
            self.api.add_user_realm_roles(realm_name, identity, missing_roles)


def realm_path(realm: str, *segments: str) -> str:
    quoted = [quote(segment, safe="") for segment in (realm, *segments)]
    return "/".join(["/admin/realms", *quoted])


class ComposeRecovery:
    def __init__(self, compose_file: Path, service: str):
        self.compose_file = compose_file
        self.service = service

    def command(self, arguments: list[str], environment: dict[str, str] | None = None) -> None:
        if shutil.which("docker") is None:
            fail("docker is required for administrator recovery")
        command = ["docker", "compose", "-f", str(self.compose_file), *arguments]
        result = run_process(command, env=environment, capture_output=True, text=True)
        if result.returncode != 0:
            fail(f"docker compose command failed with exit code {result.returncode}")

    def start(self, username: str, password: str) -> None:
        self.command(["stop", self.service])
        environment = dict(os.environ)
        environment["BAUKIT_TEMP_ADMIN_USERNAME"] = username
        environment["BAUKIT_TEMP_ADMIN_PASSWORD"] = password
        self.command(
            [
                "run",
                "--rm",
                "--no-deps",
                "-e",
                "BAUKIT_TEMP_ADMIN_USERNAME",
                "-e",
                "BAUKIT_TEMP_ADMIN_PASSWORD",
                self.service,
                "bootstrap-admin",
                "user",
                "--no-prompt",
                "--username:env",
                "BAUKIT_TEMP_ADMIN_USERNAME",
                "--password:env",
                "BAUKIT_TEMP_ADMIN_PASSWORD",
            ],
            environment,
        )
        self.command(["up", "-d", "--wait", self.service])


def first_password(user: dict[str, Any]) -> dict[str, Any] | None:
    credentials = user.get("credentials")
    if not isinstance(credentials, list):
        return None
    for credential in credentials:
        if isinstance(credential, dict) and credential.get("type") == "password":
            return credential
    return None


def repair_master_admin(api: KeycloakApi, username: str, password: str) -> None:
    matches = api.find("master", "users", "username", username)
    credential = {"type": "password", "value": password, "temporary": False}
    if matches:
        identity = matches[0].get("id")
        if not isinstance(identity, str):
            fail("configured master administrator has no id")
        api.reset_password("master", identity, credential)
    else:
        api.create(
            "master",
            "users",
            {"username": username, "enabled": True, "credentials": [credential]},
        )
        matches = api.find("master", "users", "username", username)
        identity = matches[0].get("id") if matches else None
        if not isinstance(identity, str):
            fail("configured master administrator could not be recreated")
    roles = {role.get("name") for role in api.user_realm_roles("master", identity)}
    if "admin" not in roles:
        api.add_user_realm_roles("master", identity, [api.realm_role("master", "admin")])


def delete_master_user(api: KeycloakApi, username: str) -> None:
    matches = api.find("master", "users", "username", username)
    if len(matches) != 1 or not isinstance(matches[0].get("id"), str):
        fail("temporary recovery administrator could not be identified for cleanup")
    api.delete("master", "users", matches[0]["id"])


@dataclass(frozen=True)
class RecoveryHooks:
    start: Callable[[str, str], None]
    repair: Callable[[str, str, str], None]
    cleanup: Callable[[str, str], None]


def run_with_recovery(
    authenticate: Callable[[str, str], str],
    administrator: tuple[str, str],
    action: Callable[[str], None],
    hooks: RecoveryHooks,
) -> bool:
    username, password = administrator
    try:
        token = authenticate(username, password)
    except AuthenticationError:
        temporary_username = f"baukit-recovery-{secrets.token_hex(10)}"
        temporary_password = secrets.token_urlsafe(32)
        hooks.start(temporary_username, temporary_password)
        token = authenticate(temporary_username, temporary_password)
        pending: BaseException | None = None
        try:
            action(token)
        except BaseException as error:
            pending = error
        try:
            hooks.repair(token, username, password)
        except BaseException as error:
            if pending is None:
                pending = error
        try:
            hooks.cleanup(token, temporary_username)
        except BaseException as error:
            cleanup_error = ReconcileError("temporary recovery administrator cleanup failed")
            if pending is not None:
                raise cleanup_error from pending
            raise cleanup_error from error
        if pending is not None:
            raise pending from pending.__cause__
        return True
    action(token)
    return False


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--realm", type=Path, default=Path("keycloak/realm.json"))
    parser.add_argument("--policy", type=Path, default=Path("keycloak/realm-policy.json"))
    parser.add_argument("--config", type=Path, default=Path("keycloak/reconcile.json"))
    parser.add_argument("--keycloak-url", default=DEFAULT_KEYCLOAK_URL)
    parser.add_argument("--compose-file", type=Path, default=Path("compose.yaml"))
    parser.add_argument("--compose-service", default="keycloak")
    parser.add_argument("--admin-username", default="admin")
    parser.add_argument("--admin-password-env", default="KC_BOOTSTRAP_ADMIN_PASSWORD")
    parser.add_argument("--client-origin", action="append", default=[])
    parser.add_argument("--client-redirect", action="append", default=[])
    parser.add_argument("--reset-password", action="append", default=[])
    parser.add_argument("--check", action="store_true")
    arguments = parser.parse_args(argv)
    try:
        desired = keycloak_policy.load_json(arguments.realm)
        policy = keycloak_policy.load_json(arguments.policy)
        config = load_reconcile_config(arguments.config)
        apply_client_overrides(config, arguments.client_origin, arguments.client_redirect)
        validate_inputs(desired, policy, config)
        if arguments.check:
            print("Keycloak reconciliation inputs are valid.")
            return 0
        unknown_resets = sorted(set(arguments.reset_password) - set(config["users"]))
        if unknown_resets:
            fail(f"password reset names unselected users: {', '.join(unknown_resets)}")
        admin_password = os.environ.get(arguments.admin_password_env, "admin")
        unauthenticated_api = KeycloakApi(arguments.keycloak_url)
        recovery = ComposeRecovery(arguments.compose_file, arguments.compose_service)

        def authenticate(username: str, password: str) -> str:
            return unauthenticated_api.authenticate(username, password)

        def reconcile(token: str) -> None:
            RealmReconciler(KeycloakApi(arguments.keycloak_url, token)).reconcile(
                desired, config, set(arguments.reset_password)
            )

        recovered = run_with_recovery(
            authenticate,
            (arguments.admin_username, admin_password),
            reconcile,
            RecoveryHooks(
                start=recovery.start,
                repair=lambda token, username, password: repair_master_admin(
                    KeycloakApi(arguments.keycloak_url, token), username, password
                ),
                cleanup=lambda token, username: delete_master_user(
                    KeycloakApi(arguments.keycloak_url, token), username
                ),
            ),
        )
    except (keycloak_policy.PolicyError, ReconcileError) as error:
        print(f"Keycloak reconciliation failed: {error}", file=sys.stderr)
        return 1
    print(
        "Keycloak development realm reconciled"
        + (" after administrator recovery." if recovered else ".")
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
