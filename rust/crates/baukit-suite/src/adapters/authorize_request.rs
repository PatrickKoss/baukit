use serde::Deserialize;
use utoipa::ToSchema;

use crate::services::AuthorizationRequest;

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct AuthorizeRequest {
    client: String,
    state: String,
    code_challenge: String,
    hint: Option<String>,
    #[serde(default)]
    automatic: bool,
}

impl From<AuthorizeRequest> for AuthorizationRequest {
    fn from(request: AuthorizeRequest) -> Self {
        Self {
            client: request.client,
            state: request.state,
            code_challenge: request.code_challenge,
            hint: request.hint,
            automatic: request.automatic,
        }
    }
}
