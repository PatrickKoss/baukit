use std::{error::Error, time::Duration};

use baukit_auth::{OidcConfig, OidcVerifier, Principal, PrincipalClaimMapping, access::Caller};
use baukit_erasure::with_system_writes;
use baukit_test::{MockOidcServer, MockOidcSession};

pub const AUDIENCE: &str = "{{ context.app_name }}-backend";
/// Client of the product's own app. Its tokens are sessions, every other token is an agent.
pub const OWN_CLIENT: &str = "{{ context.app_name }}-web";
const LIFETIME: Duration = Duration::from_secs(300);

pub async fn verifier(issuer: &MockOidcServer) -> Result<OidcVerifier, Box<dyn Error>> {
    let config = OidcConfig::new(issuer.issuer(), AUDIENCE)?
        .with_clock_skew(Duration::ZERO)
        .with_principal_claims(PrincipalClaimMapping::new().client_id_claim("azp"))
        .with_first_party_clients([OWN_CLIENT])?;
    Ok(OidcVerifier::discover(config).await?)
}

pub fn token(issuer: &MockOidcServer, subject: &str) -> Result<String, Box<dyn Error>> {
    let claims = issuer.claims(subject, AUDIENCE, LIFETIME)?;
    Ok(issuer.mint(&claims.claim("azp", OWN_CLIENT))?)
}

/// An access token that `client`, an app of someone else, got from the person for `scopes`.
pub fn agent_token(
    issuer: &MockOidcServer,
    subject: &str,
    client: &str,
    audience: &str,
    scopes: &str,
) -> Result<String, Box<dyn Error>> {
    let claims = issuer
        .claims(subject, audience, LIFETIME)?
        .claim("azp", client)
        .claim("scope", scopes);
    Ok(issuer.mint(&claims)?)
}

/// A signed-in session that can refresh its access token.
pub fn session(issuer: &MockOidcServer, subject: &str) -> Result<MockOidcSession, Box<dyn Error>> {
    Ok(issuer.issue_client_session(subject, AUDIENCE, OWN_CLIENT, LIFETIME)?)
}

/// A person in the product's own app, for a repository or service call without a request.
pub fn caller() -> Caller {
    Caller::from_principal(&Principal::new("session-caller").with_session())
}

/// Runs repository or service calls that write without a request, such as the rows a test starts
/// from. A route opens the scope itself, so never wrap a request in this.
pub async fn system_writes<F: Future>(work: F) -> F::Output {
    with_system_writes(work).await
}
