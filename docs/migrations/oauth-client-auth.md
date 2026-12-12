# OAuth client authentication

Every OAuth client in Baukit now takes a `baukit_auth::client_auth::ClientAuth` instead of a secret. It
names the method, so a product can use a client secret or a token file without other code.

## Configuration

A method setting has the key `method` and the key that the method needs.

| `method` | Other key |
|---|---|
| `none` | none |
| `client_secret_basic` | `client_secret` |
| `client_secret_post` | `client_secret` |
| `client_assertion_file` | `path` |

The old settings had a fixed method each. Set the method in the last column to keep what your product
sends today.

| Old setting | New setting | Method before |
|---|---|---|
| `mcp.introspection_client_secret` | `mcp.introspection_client_auth` | `client_secret_basic` |
| `client_secret` of `HubClientConfig` | `client_auth` | `client_secret_post` |
| `auth.browser_session.client_secret` of a generated backend | `auth.browser_session.client_auth` | `client_secret_basic` |
| `auth.identity_admin_client_secret` of a generated OIDC backend | `auth.identity_admin_client_auth` | `client_secret_post` |

For example, `APP__MCP__INTROSPECTION_CLIENT_SECRET` becomes two variables:

```text
APP__MCP__INTROSPECTION_CLIENT_AUTH__METHOD=client_secret_basic
APP__MCP__INTROSPECTION_CLIENT_AUTH__CLIENT_SECRET=...
```

Keep the secret in the secret store and rename its key along with the setting. The process stops at
startup when `mcp.introspection_client_secret` is still set, when the method is unknown, or when a key
does not belong to the method. Generated backends ignore the two old `auth` settings. Without the new
ones the browser session sends no secret, and the API does not start outside `local` because the
deletion client has no credential. Clerk and WorkOS keep `auth.identity_admin_client_secret` for their
API key.

## Code

| Before | After |
|---|---|
| `BrowserSessionConfig::with_client_secret(secret)` | `with_client_auth(ClientAuth::ClientSecretBasic { client_secret })` |
| `KeycloakDeletionConfig { client_secret, .. }` | `client_auth: ClientAuth::ClientSecretPost { client_secret }` |
| `KeycloakIntrospectionConfig::new(issuer, id, secret)` | `new(issuer, id, ClientAuth::ClientSecretBasic { client_secret })` |
| `HubClientConfig { client_secret, .. }` | `client_auth: Some(ClientAuth::ClientSecretPost { client_secret })` |
| `ApiDeletionConfig { api_key: Secret, .. }` | `api_key: LiveSecret` |
| `HubClientConfig { token: Option<Secret>, .. }` | `token: Option<LiveSecret>` |

`client_secret` is a `baukit_config::LiveSecret`. Use that type for the field in your product
configuration, or the whole `ClientAuth`. `LiveSecret` follows its file in the secrets directory, so a
rotated secret needs no restart. `LiveSecret::fixed(secret)` wraps a value that never changes. Mark the
fields `#[serde(skip_serializing)]`. A `LiveSecret` setting that is present but blank stops the process
at startup, so remove an empty `token` instead of leaving it blank.

Matches on `IdpError` need an arm for `ClientRefused`, and matches on `IdpDiscoveryError` one for
`ClientAuth`.

## Behavior

- The browser session fails at startup when the IdP's discovery document does not list the method in
  `token_endpoint_auth_methods_supported`. The Keycloak deletion probe fails for the same reason, and
  with it the readiness check that uses it. `none` is not checked.
- A wrong client secret no longer ends browser sessions. The refresh answers 503 and the session works
  again once the secret is right.
- After `invalid_client`, or 401 with `unauthorized_client` from Keycloak, a client rereads the secret
  files once and repeats the request if the secret changed. During a rotation, the requests that meet
  the old secret succeed on the second attempt once the pod has the new file.

[Authenticate to the provider and rotate the credential](../guide/auth.md#authenticate-to-the-provider-and-rotate-the-credential)
says which method to pick for each provider and how to rotate with overlap.
