use std::{error::Error, time::Duration};

use baukit_auth::{OidcConfig, OidcVerifier};
use baukit_test::MockOidcServer;

pub const AUDIENCE: &str = "{{ context.app_name }}-backend";
/// Client of the product's own app. Its tokens are sessions, every other token is an agent.
pub const OWN_CLIENT: &str = "{{ context.app_name }}-web";
const LIFETIME: Duration = Duration::from_secs(300);

pub async fn verifier(issuer: &MockOidcServer) -> Result<OidcVerifier, Box<dyn Error>> {
    let config = OidcConfig::new(issuer.issuer(), AUDIENCE)?;
    let config = config.with_first_party_clients([OWN_CLIENT])?;
    Ok(OidcVerifier::discover(config).await?)
}

pub fn token(issuer: &MockOidcServer, subject: &str) -> Result<String, Box<dyn Error>> {
    let claims = issuer.claims(subject, AUDIENCE, LIFETIME)?;
    Ok(issuer.mint(&claims.claim("azp", OWN_CLIENT))?)
}
