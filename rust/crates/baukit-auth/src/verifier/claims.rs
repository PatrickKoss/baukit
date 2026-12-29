use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use serde::Deserialize;
use serde_json::Value;

use super::{
    JwtClaims, Principal, ProfileClaim, TokenVerification, VerificationError, is_access_token_type,
};
use crate::OidcConfig;
use crate::authorized_party::{validate_clerk_authorized_party, validate_client_id};
use crate::config::{ClaimPath, SessionRule, TokenProfile};
use crate::kernels::{TimeError, claims_time_valid};

/// Clerk machine ids, the subject of machine-to-machine tokens. Source:
/// <https://github.com/clerk/javascript/blob/main/packages/backend/src/tokens/machine.ts>
const CLERK_MACHINE_PREFIX: &str = "mch_";

impl JwtClaims {
    pub(super) fn validate(
        mut self,
        config: &OidcConfig,
        verification: TokenVerification<'_>,
        typ: Option<&str>,
        now: u64,
    ) -> Result<Principal, VerificationError> {
        let subject = self
            .sub
            .as_deref()
            .filter(|subject| !subject.is_empty())
            .map(str::to_owned)
            .ok_or(VerificationError::MissingSubject)?;
        if self.iss.as_deref() != Some(config.issuer.as_str()) {
            return Err(VerificationError::WrongIssuer);
        }
        validate_token_profile(&self, config, verification, typ)?;
        let skew = config.clock_skew.as_secs();
        let expiry = self.exp.ok_or(VerificationError::MissingExpiry)?;
        claims_time_valid(
            saturating_i64(expiry),
            self.nbf.map(saturating_i64),
            saturating_i64(now),
            saturating_i64(skew),
        )
        .map_err(|error| match error {
            TimeError::Expired => VerificationError::Expired,
            TimeError::NotYetValid => VerificationError::NotYetValid,
        })?;
        let session = matches!(verification, TokenVerification::Access)
            && is_session(&self.extra, &config.session_rule);
        let mapped_time = self
            .extra
            .remove(config.claim_mapping.authenticated_at.as_ref());
        let auth_time = self.extra.remove("auth_time");
        let authenticated_at = authentication_time(mapped_time.or(auth_time).as_ref(), now, skew)?;
        let organization = mapped_claim(&self.extra, config.claim_mapping.organization.as_ref())?;
        let tenant = mapped_claim(&self.extra, config.claim_mapping.tenant.as_ref())?;
        let client_id = mapped_claim(&self.extra, config.claim_mapping.client_id.as_ref())?;
        let scopes = scope_claim(self.extra.get(config.claim_mapping.scope.as_ref()))?;
        let profile_claims = selected_profile_claims(&self.extra, &config.claim_mapping.profile);
        Ok(Principal {
            subject,
            issuer: Some(config.issuer().to_owned()),
            authenticated_at,
            organization,
            tenant,
            client_id,
            scopes,
            profile_claims,
            api_token: None,
            api_token_is_stored: false,
            session,
        })
    }
}

/// `act` names somebody who acts for the user, so the user is not there. Source:
/// <https://www.rfc-editor.org/rfc/rfc8693#section-4.1>.
fn is_session(claims: &BTreeMap<String, Value>, rule: &SessionRule) -> bool {
    if claims.contains_key("act") {
        return false;
    }
    let claim = |name| {
        claims
            .get(name)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };
    match rule {
        SessionRule::Never => false,
        SessionRule::FirstPartyClients(clients) => {
            claim("azp").is_some_and(|client| clients.contains(client))
        }
        SessionRule::SessionId => claim("sid").is_some(),
    }
}

fn saturating_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

pub(super) fn authentication_time(
    value: Option<&Value>,
    now: u64,
    skew: u64,
) -> Result<Option<Timestamp>, VerificationError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let seconds = value.as_u64().ok_or(VerificationError::MalformedToken)?;
    let timestamp = i64::try_from(seconds)
        .ok()
        .and_then(|seconds| jiff::Timestamp::from_second(seconds).ok())
        .ok_or(VerificationError::MalformedToken)?;
    if seconds > now.saturating_add(skew) {
        return Err(VerificationError::NotYetValid);
    }
    Ok(Some(timestamp))
}

pub(super) fn validate_token_profile(
    claims: &JwtClaims,
    config: &OidcConfig,
    verification: TokenVerification<'_>,
    typ: Option<&str>,
) -> Result<(), VerificationError> {
    if let TokenVerification::Id { client_id, .. } = verification {
        return validate_id_token_client(claims, client_id);
    }
    if claims.extra.contains_key("nonce") {
        return Err(VerificationError::WrongTokenType);
    }
    if !config.audiences.is_empty() {
        validate_audience(claims, config)?;
    } else if config.token_profile.refuses_audience() && claims.aud.is_some() {
        return Err(VerificationError::WrongAudience);
    }
    match &config.token_profile {
        TokenProfile::Oidc => validate_oidc_authorized_party(claims, config),
        TokenProfile::Clerk {
            authorized_parties,
            allow_missing_azp,
        } => {
            validate_clerk_authorized_party(
                claims.extra.get("azp"),
                authorized_parties,
                *allow_missing_azp,
            )?;
            let oauth_token =
                claims.extra.contains_key("client_id") || typ.is_some_and(is_access_token_type);
            if oauth_token || is_clerk_machine_token(claims) {
                return Err(VerificationError::WrongTokenType);
            }
            Ok(())
        }
        TokenProfile::ClientBound { client_ids, .. } => {
            validate_client_id(claims.extra.get("client_id"), Some(client_ids))
        }
        TokenProfile::ScopeBound { required_scopes } => {
            validate_client_id(claims.extra.get("client_id"), None)?;
            let granted = scope_claim(claims.extra.get(config.claim_mapping.scope.as_ref()))?;
            if required_scopes.is_subset(&granted) {
                Ok(())
            } else {
                Err(VerificationError::MissingScope)
            }
        }
    }
}

fn is_clerk_machine_token(claims: &JwtClaims) -> bool {
    claims
        .sub
        .as_deref()
        .is_some_and(|subject| subject.starts_with(CLERK_MACHINE_PREFIX))
}

fn validate_oidc_authorized_party(
    claims: &JwtClaims,
    config: &OidcConfig,
) -> Result<(), VerificationError> {
    if let Some(allowed_clients) = &config.allowed_clients {
        return match claims.extra.get("azp") {
            Some(Value::String(client)) if allowed_clients.contains(client) => Ok(()),
            _ => Err(VerificationError::WrongAuthorizedParty),
        };
    }
    match claims.extra.get("azp") {
        Some(Value::String(_)) => Ok(()),
        _ if !has_several_audiences(claims) => Ok(()),
        _ => Err(VerificationError::WrongAuthorizedParty),
    }
}

fn validate_id_token_client(claims: &JwtClaims, client_id: &str) -> Result<(), VerificationError> {
    if !claims
        .aud
        .as_ref()
        .is_some_and(|audience| audience.values().any(|value| value == client_id))
    {
        return Err(VerificationError::WrongAudience);
    }
    match claims.extra.get("azp") {
        None if !has_several_audiences(claims) => Ok(()),
        Some(Value::String(client)) if client == client_id => Ok(()),
        _ => Err(VerificationError::WrongAuthorizedParty),
    }
}

pub(super) fn has_several_audiences(claims: &JwtClaims) -> bool {
    claims
        .aud
        .as_ref()
        .is_some_and(|audience| audience.values().count() > 1)
}

pub(super) fn validate_audience(
    claims: &JwtClaims,
    config: &OidcConfig,
) -> Result<(), VerificationError> {
    let audience = claims
        .aud
        .as_ref()
        .ok_or(VerificationError::WrongAudience)?;
    if audience
        .values()
        .any(|audience| config.audiences.contains(audience))
    {
        Ok(())
    } else {
        Err(VerificationError::WrongAudience)
    }
}

pub(super) fn scope_claim(value: Option<&Value>) -> Result<BTreeSet<String>, VerificationError> {
    match value {
        None | Some(Value::Null) => Ok(BTreeSet::new()),
        Some(Value::String(scopes)) => {
            Ok(scopes.split_ascii_whitespace().map(str::to_owned).collect())
        }
        Some(Value::Array(scopes)) => scopes
            .iter()
            .map(|scope| match scope {
                Value::String(scope) if !scope.is_empty() => Ok(scope.clone()),
                _ => Err(VerificationError::InvalidPrincipalContext),
            })
            .collect(),
        Some(_) => Err(VerificationError::InvalidPrincipalContext),
    }
}

pub(super) fn selected_profile_claims(
    claims: &BTreeMap<String, Value>,
    selected: &BTreeSet<String>,
) -> BTreeMap<String, ProfileClaim> {
    selected
        .iter()
        .filter_map(|name| {
            let claim = match claims.get(name)? {
                Value::String(value) => ProfileClaim::String(value.clone()),
                Value::Bool(value) => ProfileClaim::Bool(*value),
                _ => return None,
            };
            Some((name.clone(), claim))
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Audience {
    One(String),
    Many(Vec<String>),
}

impl Audience {
    pub(super) fn values(&self) -> std::slice::Iter<'_, String> {
        match self {
            Self::One(value) => std::slice::from_ref(value).iter(),
            Self::Many(values) => values.iter(),
        }
    }
}

fn mapped_claim(
    claims: &BTreeMap<String, Value>,
    claim_path: Option<&ClaimPath>,
) -> Result<Option<String>, VerificationError> {
    let Some(claim_path) = claim_path else {
        return Ok(None);
    };
    let mut segments = claim_path.segments().iter();
    let Some(first) = segments.next() else {
        return Ok(None);
    };
    let mut value = claims.get(first);
    for segment in segments {
        value = match value {
            None | Some(Value::Null) => return Ok(None),
            Some(Value::Object(object)) => object.get(segment),
            Some(_) => return Err(VerificationError::InvalidPrincipalContext),
        };
    }
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) if !value.is_empty() => Ok(Some(value.clone())),
        Some(_) => Err(VerificationError::InvalidPrincipalContext),
    }
}

#[cfg(test)]
#[path = "claims_tests.rs"]
mod tests;
