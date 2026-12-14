# Session tokens with an audience

`ClerkVerifier` and `WorkOsVerifier` of `baukit-auth` now answer 401 to a token that carries an `aud` claim,
unless `with_audiences` names one of its audiences. Before, they ignored `aud`, so a token from a JWT template
made for another service passed as a session.

Default Clerk and WorkOS session tokens have no `aud`. A product whose tokens all come from Clerk or WorkOS itself
has nothing to do. Where a Keycloak realm stands in for the provider, its tokens often carry `aud`, and then the API
answers 401 to every signed-in request. Tests that mint their own tokens do not show it.

## Steps

1. Look for `aud` in the Clerk session token settings and JWT templates, or in the WorkOS JWT template, whose
   tokens your API accepts.
2. If one writes `aud`, set `with_audiences`. In a generated product the verifier is in
   `backend/crates/<product>-bin/src/identity.rs`:

   ```rust
   let verifier = ClerkVerifier::new(&config.issuer, config.authorized_parties.clone())?
       .with_audiences(["orders-api"])?;
   ```

   The API then also refuses tokens without `aud`.
3. Check each Keycloak realm that stands in for Clerk or WorkOS, in the repository and on the cluster. Sign in with
   each web and mobile client, decode the access token and look for `aud`. Two things write it:
   - An audience mapper (`oidc-audience-mapper`) on the client. Remove it.
   - The client scope `roles`, whose mapper `audience resolve` adds `account`. A client without
     `defaultClientScopes` gets that scope from the realm. Set `defaultClientScopes` to the scopes the client needs,
     without `roles`. The generated realm uses `["basic"]` and writes the provider's claims with its own mappers.

   Leave the MCP client as it is, because its verifier is a different one. Change a running realm before you deploy
   the new API. The old API accepts tokens without `aud`.
4. Rename a custom `client_id` claim in a Clerk session token template. `ClerkVerifier` refuses every token with
   that claim.
5. In tests, mint Clerk and WorkOS session tokens without `aud`. The auth negative suite does it with
   `AuthNegativeCase::without_audience(&issuer).claim("azp", "https://app.example").sessions_only()`.
   `MockOidcServer::claims` always sets one, so set `claims.aud = None` on its result.
6. In a generated product, take `backend/tests/provider_config.rs` from the auth template. The old tests send
   `aud` and `client_id` to the Clerk verifier.
