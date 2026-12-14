# Session tokens with an audience

`ClerkVerifier` and `WorkOsVerifier` of `baukit-auth` now answer 401 to a token that carries an `aud` claim,
unless `with_audiences` names one of its audiences. Before, they ignored `aud`, so a token from a JWT template
made for another service passed as a session.

Default Clerk and WorkOS session tokens have no `aud`. A product that uses them has nothing to do.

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
3. Rename a custom `client_id` claim in a Clerk session token template. `ClerkVerifier` refuses every token with
   that claim.
4. In tests, mint Clerk and WorkOS session tokens without `aud`. The auth negative suite does it with
   `AuthNegativeCase::without_audience(&issuer).claim("azp", "https://app.example").sessions_only()`.
5. In a generated product, take `backend/tests/provider_config.rs` from the auth template. The old tests send
   `aud` and `client_id` to the Clerk verifier.
