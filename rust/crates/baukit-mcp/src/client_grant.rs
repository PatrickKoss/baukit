use std::{collections::BTreeMap, fmt::Display};

use baukit_auth::{
    access::Permission,
    ask_first::{MUST_ASK_FIRST_CODE, MustAskFirst},
    chosen_objects::{SELECTION_UNSUPPORTED_CODE, SelectionUnsupported},
    client_grant::{
        ClientGrantStore, GRANT_REQUIRED_CODE, GrantCheck, GrantDenial, GrantOwner, GrantRequired,
        ManageUrl,
    },
    credential_usage::{GRANT_LIMIT_REACHED_CODE, GrantLimitReached},
    pending_action::{APPROVAL_REQUIRED_CODE, ApprovalRequired},
};
use baukit_core::{
    clock::{Clock, SystemClock},
    error_text::error_without_values,
};
use serde_json::{Map, Value, json};

use crate::{AuthenticationPolicy, PolicyDenial, Principal, ToolError, VerifiedPrincipal};

/// Reads the stored grant of an OAuth client after another policy admitted the request.
///
/// A client may use what `P` leaves it **and** what the user allows in the settings of the product.
/// `P` runs first, so a token that introspection refuses never creates a grant.
///
/// ```
/// use baukit_auth::client_grant::{ClientGrantStore, GrantCheck, GrantOwner};
/// use baukit_mcp::{AuthenticationPolicy, ClientGrantPolicy, SelectedPolicy};
///
/// fn policy<P: AuthenticationPolicy>(
///     selected: SelectedPolicy<P>,
///     check: GrantCheck<impl ClientGrantStore, impl GrantOwner>,
/// ) -> impl AuthenticationPolicy {
///     ClientGrantPolicy::new(selected, check)
/// }
/// ```
pub struct ClientGrantPolicy<P, S, O, C = SystemClock> {
    inner: P,
    check: GrantCheck<S, O, C>,
}

impl<P, S, O, C> ClientGrantPolicy<P, S, O, C> {
    /// Reads the grants with `check` for the requests that `inner` admits.
    #[must_use]
    pub const fn new(inner: P, check: GrantCheck<S, O, C>) -> Self {
        Self { inner, check }
    }
}

impl<P, S, O, C> AuthenticationPolicy for ClientGrantPolicy<P, S, O, C>
where
    P: AuthenticationPolicy,
    S: ClientGrantStore,
    O: GrantOwner,
    C: Clock,
{
    async fn authenticate(
        &self,
        principal: &VerifiedPrincipal,
        token: &str,
    ) -> Result<Principal, PolicyDenial> {
        let admitted = self.inner.authenticate(principal, token).await?;
        let caller = self
            .check
            .caller(principal)
            .await
            .map_err(|denial| match denial {
                GrantDenial::GrantRequired(denial) => PolicyDenial::GrantRequired(denial),
                GrantDenial::UnknownAccount => PolicyDenial::Inactive,
                GrantDenial::Unavailable(error) => {
                    tracing::error!(
                        error = %error_without_values(&error),
                        "MCP answered as unavailable"
                    );
                    PolicyDenial::Unavailable
                }
            })?;
        Ok(admitted.with_caller(caller))
    }
}

/// The denial when the stored grant lacks one of `scopes`, which a new sign-in cannot change.
pub(crate) fn grant_required(
    principal: &Principal,
    scopes: &[&'static str],
) -> Option<GrantRequired> {
    let needed: Vec<_> = scopes.iter().copied().map(Permission::new).collect();
    principal.caller()?.grant_required(&needed)
}

/// The denial when the user wants to approve one of `scopes` first and the tool, resource or prompt
/// cannot ask.
pub(crate) fn must_ask_first(
    principal: &Principal,
    scopes: &[&'static str],
) -> Option<MustAskFirst> {
    let needed: Vec<_> = scopes.iter().copied().map(Permission::new).collect();
    principal.credential().must_ask_first(&needed)
}

/// The denial when the user limited the credential to chosen objects and the tool, resource or prompt
/// cannot be limited to them.
pub(crate) fn selection_unsupported(
    principal: &Principal,
    permissions: &[Permission],
    selects: bool,
) -> Option<SelectionUnsupported> {
    principal
        .credential()
        .selection_unsupported(permissions, selects)
}

/// The JSON of a denial, with the error code under `code_key`.
pub(crate) fn denial_content(denial: &GrantRequired, code_key: &str) -> Value {
    let mut content: Map<_, _> = denial.details().into_iter().collect();
    content.insert(code_key.to_owned(), json!(GRANT_REQUIRED_CODE));
    content.insert("message".to_owned(), json!(advice(denial)));
    Value::Object(content)
}

/// Models read this text and pass it on to the user.
fn advice(denial: &GrantRequired) -> String {
    let place = denial
        .manage_url()
        .map_or_else(String::new, |url| format!(" at {url}"));
    format!("{denial} Only the user can change that{place}. Signing in again does not help.")
}

impl From<GrantRequired> for ToolError {
    /// Names the missing permissions and the settings page, so the model can tell the user.
    fn from(denial: GrantRequired) -> Self {
        Self::new(GRANT_REQUIRED_CODE, advice(&denial))
            .with_structured_content(denial_content(&denial, "code"))
    }
}

impl From<GrantLimitReached> for ToolError {
    /// Names the limit, its reset and the settings page, so the model stops and can tell the user.
    fn from(denial: GrantLimitReached) -> Self {
        let place = denial
            .manage_url()
            .map_or_else(String::new, |url| format!(" at {url}"));
        let message = format!(
            "{denial} Only the user can raise the limit{place}. A retry before then does not help."
        );
        with_details(GRANT_LIMIT_REACHED_CODE, message, denial.details())
    }
}

impl From<ApprovalRequired> for ToolError {
    /// Names the waiting action and the settings page, so the model stops and tells the user.
    fn from(answer: ApprovalRequired) -> Self {
        let place = answer
            .manage_url()
            .map_or_else(String::new, |url| format!(" The page is {url}."));
        let message = format!("{}{place}", answer.message());
        with_details(APPROVAL_REQUIRED_CODE, message, answer.details())
    }
}

impl From<MustAskFirst> for ToolError {
    /// Names the permissions that need an approval and the settings page.
    fn from(denial: MustAskFirst) -> Self {
        let message = settings_advice(&denial, denial.manage_url());
        with_details(MUST_ASK_FIRST_CODE, message, denial.details())
    }
}

impl From<SelectionUnsupported> for ToolError {
    /// Names the closed permissions and the settings page, but no object.
    fn from(denial: SelectionUnsupported) -> Self {
        let message = settings_advice(&denial, denial.manage_url());
        with_details(SELECTION_UNSUPPORTED_CODE, message, denial.details())
    }
}

fn settings_advice(denial: &impl Display, manage_url: Option<&ManageUrl>) -> String {
    let place = manage_url.map_or_else(String::new, |url| format!(" at {url}"));
    format!("{denial} Only the user can change that{place}.")
}

/// The JSON of a [`SelectionUnsupported`], for a protocol error.
pub(crate) fn selection_unsupported_content(denial: &SelectionUnsupported) -> Value {
    content(
        SELECTION_UNSUPPORTED_CODE,
        &settings_advice(denial, denial.manage_url()),
        denial.details(),
    )
}

/// The JSON of a [`MustAskFirst`], for a protocol error.
pub(crate) fn must_ask_first_content(denial: &MustAskFirst) -> Value {
    content(
        MUST_ASK_FIRST_CODE,
        &settings_advice(denial, denial.manage_url()),
        denial.details(),
    )
}

fn content(code: &str, message: &str, details: BTreeMap<String, Value>) -> Value {
    let mut content: Map<_, _> = details.into_iter().collect();
    content.insert("code".to_owned(), json!(code));
    content.insert("message".to_owned(), json!(message));
    Value::Object(content)
}

fn with_details(code: &str, message: String, details: BTreeMap<String, Value>) -> ToolError {
    let content = content(code, &message, details);
    ToolError::new(code, message).with_structured_content(content)
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use super::*;

    const MANAGE: &str = "https://app.example/settings/agents";

    #[test]
    fn a_reached_limit_tells_the_model_when_to_write_again()
    -> Result<(), Box<dyn std::error::Error>> {
        let denial = GrantLimitReached::new(NonZeroU32::MIN, "2026-12-31T12:00:00Z".parse()?)
            .with_manage_url(Some(ManageUrl::new(MANAGE)?));
        let error = ToolError::from(denial);
        assert_eq!(error.code, "grant_limit_reached");
        let content = error
            .into_result()
            .structured_content
            .ok_or("structured content")?;
        assert_eq!(content["code"], "grant_limit_reached");
        assert_eq!(content["limit"], 1);
        assert_eq!(content["resetsAt"], "2027-01-01T00:00:00Z");
        assert_eq!(content["manageUrl"], MANAGE);
        let message = content["message"].as_str().ok_or("message")?;
        assert!(message.contains(MANAGE), "{message}");
        assert!(message.contains("2027-01-01T00:00:00Z"), "{message}");
        Ok(())
    }

    #[test]
    fn a_refused_spend_tells_the_model_that_units_ran_out() -> Result<(), Box<dyn std::error::Error>>
    {
        let limit = NonZeroU32::new(50).ok_or("a limit")?;
        let denial = GrantLimitReached::for_spend(limit, "2026-12-31T12:00:00Z".parse()?);
        let error = ToolError::from(denial);
        assert_eq!(error.code, "grant_limit_reached");
        assert!(error.message.contains("daily spending limit of 50"));
        let content = error
            .into_result()
            .structured_content
            .ok_or("structured content")?;
        assert_eq!(content["limit"], 50);
        assert_eq!(content["resetsAt"], "2027-01-01T00:00:00Z");
        Ok(())
    }
}
