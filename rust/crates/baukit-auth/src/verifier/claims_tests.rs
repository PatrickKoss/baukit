use serde_json::json;

use super::*;

const ISSUER: &str = "https://issuer.example";

#[derive(Clone, Copy, Debug)]
enum Profile {
    Oidc,
    OidcWithClient,
    OidcAllowList,
    Clerk { allow_missing: bool },
    ClientBound,
    ClerkOAuth,
    ScopeBound,
}

fn config(profile: Profile) -> OidcConfig {
    let base = || OidcConfig::new(ISSUER, "api").expect("config");
    match profile {
        Profile::Oidc => base(),
        Profile::OidcWithClient => base().with_client_id("web").expect("client"),
        Profile::OidcAllowList => base().with_allowed_clients(["web"]).expect("clients"),
        Profile::Clerk { allow_missing } => {
            let config = OidcConfig::clerk(ISSUER, ["https://app"]).expect("clerk");
            if allow_missing {
                config.allowing_missing_authorized_party()
            } else {
                config
            }
        }
        Profile::ClientBound => {
            OidcConfig::client_bound(ISSUER, ["cli", "assistant"]).expect("client bound")
        }
        Profile::ClerkOAuth => OidcConfig::client_bound(ISSUER, ["cli", "assistant"])
            .expect("client bound")
            .allowing_unchecked_audience(),
        Profile::ScopeBound => OidcConfig::scope_bound(ISSUER, ["read"]).expect("scope bound"),
    }
}

fn audience_values(aud: &Value) -> Vec<&str> {
    match aud {
        Value::String(one) => vec![one.as_str()],
        Value::Array(many) => many.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

/// Independent statement of the access-token rules, kept as a flat table.
fn expected(
    profile: Profile,
    aud: &Value,
    azp: &Value,
    client_id: Option<&Value>,
    nonce: bool,
    (typ, sub): (Option<&str>, &str),
) -> &'static str {
    if nonce {
        return "WrongTokenType";
    }
    let audiences = audience_values(aud);
    let has_audience_rule = !matches!(
        profile,
        Profile::Clerk { .. } | Profile::ClientBound | Profile::ClerkOAuth | Profile::ScopeBound
    );
    if has_audience_rule && !audiences.contains(&"api") {
        return "WrongAudience";
    }
    if matches!(profile, Profile::Clerk { .. } | Profile::ClientBound) && !aud.is_null() {
        return "WrongAudience";
    }
    let several = audiences.len() > 1;
    let session_token = match (client_id, typ, sub) {
        (None, None | Some("JWT" | "application/jwt"), "user") => "Ok",
        _ => "WrongTokenType",
    };
    match (profile, azp) {
        (Profile::OidcAllowList, Value::String(azp)) if azp == "web" => "Ok",
        (Profile::OidcAllowList, _) => "WrongAuthorizedParty",
        (Profile::Oidc | Profile::OidcWithClient, Value::String(_)) => "Ok",
        (Profile::Oidc | Profile::OidcWithClient, _) if !several => "Ok",
        (Profile::Oidc | Profile::OidcWithClient, _) => "WrongAuthorizedParty",
        (
            Profile::Clerk {
                allow_missing: true,
            },
            Value::Null,
        ) => session_token,
        (Profile::Clerk { .. }, Value::Null) => "WrongAuthorizedParty",
        (Profile::Clerk { .. }, Value::String(azp)) if azp == "https://app" => session_token,
        (Profile::Clerk { .. }, Value::String(_)) => "WrongAuthorizedParty",
        (Profile::Clerk { .. }, _) => "InvalidPrincipalContext",
        (Profile::ClientBound | Profile::ClerkOAuth, _) => match client_id {
            Some(Value::String(id)) if matches!(id.as_str(), "cli" | "assistant") => "Ok",
            None | Some(Value::String(_) | Value::Null) => "WrongClientId",
            _ => "InvalidPrincipalContext",
        },
        (Profile::ScopeBound, _) => match client_id {
            Some(Value::String(id)) if !id.is_empty() => "Ok",
            None | Some(Value::String(_) | Value::Null) => "WrongClientId",
            _ => "InvalidPrincipalContext",
        },
    }
}

const PROFILES: [Profile; 8] = [
    Profile::Oidc,
    Profile::OidcWithClient,
    Profile::OidcAllowList,
    Profile::Clerk {
        allow_missing: true,
    },
    Profile::Clerk {
        allow_missing: false,
    },
    Profile::ClientBound,
    Profile::ClerkOAuth,
    Profile::ScopeBound,
];

const HEADER_TYPES: [Option<&str>; 7] = [
    None,
    Some("JWT"),
    Some("application/jwt"),
    Some("at+jwt"),
    Some("AT+JWT"),
    Some("application/at+jwt"),
    Some("Application/At+Jwt"),
];

const SUBJECTS: [&str; 2] = ["user", "mch_1"];

fn audiences() -> [Value; 7] {
    [
        Value::Null,
        json!("api"),
        json!("other"),
        json!([]),
        json!(["api"]),
        json!(["api", "other"]),
        json!(["other", "more"]),
    ]
}

fn parties() -> [Value; 7] {
    [
        Value::Null,
        json!("web"),
        json!("cli"),
        json!("assistant"),
        json!("https://app"),
        json!(""),
        json!(7),
    ]
}

/// `Some(Value::Null)` is a claim that is present and null.
fn client_ids() -> Vec<Option<Value>> {
    std::iter::once(None).chain(parties().map(Some)).collect()
}

/// Every combination of `aud`, `azp`, `client_id` and a nonce.
fn claim_shapes() -> Vec<(Value, Value, Option<Value>, bool)> {
    let mut shapes = Vec::new();
    for aud in audiences() {
        for azp in parties() {
            for client_id in client_ids() {
                for nonce in [false, true] {
                    shapes.push((aud.clone(), azp.clone(), client_id.clone(), nonce));
                }
            }
        }
    }
    shapes
}

fn access_claims(
    sub: &str,
    (aud, azp, client_id, nonce): &(Value, Value, Option<Value>, bool),
) -> JwtClaims {
    let mut claims = json!({"sub": sub, "iss": ISSUER, "exp": 1, "scope": "read"});
    for (name, value) in [("aud", aud), ("azp", azp)] {
        if !value.is_null() {
            claims[name] = value.clone();
        }
    }
    if let Some(client_id) = client_id {
        claims["client_id"] = client_id.clone();
    }
    if *nonce {
        claims["nonce"] = json!("n");
    }
    serde_json::from_value(claims).expect("claims")
}

/// P-05: `validate_token_profile` equals the reference table for every
/// combination of audience shape, `azp`, `client_id`, header `typ`, kind of subject and profile.
/// Guards: baukit_auth::verifier::claims::validate_token_profile
/// Mutant: crates/baukit-auth/src/verifier/claims.rs: `*allow_missing_azp` -> `true`
/// Mutant: crates/baukit-auth/src/verifier/claims.rs: `claims.extra.contains_key("client_id")` -> `claims.extra.get("client_id").is_some_and(Value::is_string)`
/// Mutant: crates/baukit-auth/src/verifier/claims.rs: `|| typ.is_some_and(is_access_token_type)` -> ``
/// Mutant: crates/baukit-auth/src/verifier/claims.rs: `|| is_clerk_machine_token(claims)` -> ``
/// Mutant: crates/baukit-auth/src/verifier/claims.rs: `config.token_profile.refuses_audience() && claims.aud.is_some()` -> `false`
/// Mutant: crates/baukit-auth/src/verifier/claims.rs: `config.token_profile.refuses_audience() &&` -> ``
#[test]
fn profile_validation_matches_reference_table() {
    let configs = PROFILES.map(|profile| (profile, config(profile)));
    for shape in claim_shapes() {
        let (aud, azp, client_id, nonce) = &shape;
        for sub in SUBJECTS {
            let claims = access_claims(sub, &shape);
            for (profile, config) in &configs {
                for typ in HEADER_TYPES {
                    let verdict =
                        validate_token_profile(&claims, config, TokenVerification::Access, typ);
                    let actual = match verdict {
                        Ok(()) => "Ok".to_owned(),
                        Err(error) => format!("{error:?}"),
                    };
                    assert_eq!(
                        actual,
                        expected(*profile, aud, azp, client_id.as_ref(), *nonce, (typ, sub)),
                        "{profile:?} {shape:?} typ {typ:?} sub {sub}"
                    );
                }
            }
        }
    }
}

#[test]
fn access_tokens_with_several_audiences_check_azp_only_with_an_allow_list() {
    let claims: JwtClaims = serde_json::from_value(
        json!({"sub": "u", "iss": ISSUER, "exp": 1, "aud": ["api", "account"], "azp": "app-web"}),
    )
    .expect("claims");
    let verdict = |profile| {
        validate_token_profile(&claims, &config(profile), TokenVerification::Access, None)
    };
    assert!(verdict(Profile::Oidc).is_ok());
    assert!(verdict(Profile::OidcWithClient).is_ok());
    assert!(matches!(
        verdict(Profile::OidcAllowList),
        Err(VerificationError::WrongAuthorizedParty)
    ));
}

#[test]
fn id_token_client_validation_rejects_multi_audience_without_azp_and_mismatched_azp() {
    let multi_without_azp: JwtClaims = serde_json::from_value(
        json!({"sub": "u", "iss": ISSUER, "exp": 1, "aud": ["client-a", "other"]}),
    )
    .expect("claims");
    assert!(matches!(
        validate_id_token_client(&multi_without_azp, "client-a"),
        Err(VerificationError::WrongAuthorizedParty)
    ));

    let wrong_azp: JwtClaims = serde_json::from_value(
        json!({"sub": "u", "iss": ISSUER, "exp": 1, "aud": "client-a", "azp": "client-b"}),
    )
    .expect("claims");
    assert!(matches!(
        validate_id_token_client(&wrong_azp, "client-a"),
        Err(VerificationError::WrongAuthorizedParty)
    ));

    let ok_multi: JwtClaims = serde_json::from_value(
        json!({"sub": "u", "iss": ISSUER, "exp": 1, "aud": ["client-a", "other"], "azp": "client-a"}),
    )
    .expect("claims");
    assert!(validate_id_token_client(&ok_multi, "client-a").is_ok());
}

#[test]
fn mapped_claim_rejects_empty_string_values() {
    let mapping = crate::PrincipalClaimMapping::default().organization_claim("org");
    let claims = BTreeMap::from([("org".to_owned(), json!(""))]);
    assert!(matches!(
        mapped_claim(&claims, mapping.organization.as_ref()),
        Err(VerificationError::InvalidPrincipalContext)
    ));
}
