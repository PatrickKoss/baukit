use std::{collections::BTreeMap, error::Error, fmt, future::Future, sync::Arc};

use axum::{
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use baukit_core::clock::{Clock, SystemClock};
use baukit_http::ApiError;
use serde_json::{Value, json};
use url::Url;
use uuid::Uuid;

use super::{ClientGrantError, ClientGrantService, ClientGrantStore, adapter_error::AdapterError};
use crate::{AuthRejection, Principal, access::Caller, axum_integration::identity_unavailable};

/// Error code of a denial that the user lifts in the settings, and that a new sign-in does not lift.
pub const GRANT_REQUIRED_CODE: &str = "grant_required";

/// Address of the page where a user changes and reconnects the clients of the account.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ManageUrl(Arc<str>);

/// The address is no absolute HTTP(S) URL, or it carries credentials.
#[derive(Clone, Copy, Debug, Eq, thiserror::Error, PartialEq)]
#[error("the settings page needs an absolute http or https URL without credentials")]
pub struct ManageUrlError;

impl ManageUrl {
    /// Parses the address of the settings page, for example `https://app.example/settings/agents`.
    ///
    /// Every client that is denied sees it.
    ///
    /// # Errors
    ///
    /// Returns [`ManageUrlError`] for a relative address, another scheme and a URL with credentials.
    pub fn new(address: &str) -> Result<Self, ManageUrlError> {
        let url = Url::parse(address).map_err(|_| ManageUrlError)?;
        let safe = matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none();
        if safe {
            Ok(Self(url.as_str().into()))
        } else {
            Err(ManageUrlError)
        }
    }

    /// Returns the normalized address.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ManageUrl {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// An OAuth client needs something that only the user can give it, in the settings of the product.
///
/// As a response it is `403 grant_required` without a `WWW-Authenticate` header, so the client does
/// not sign in again.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GrantRequired {
    missing: Vec<String>,
    manage_url: Option<ManageUrl>,
}

impl GrantRequired {
    pub(crate) const fn new(missing: Vec<String>, manage_url: Option<ManageUrl>) -> Self {
        Self {
            missing,
            manage_url,
        }
    }

    /// Returns the needed permissions that the grant lacks. It is empty when the client has no active
    /// grant at all.
    #[must_use]
    pub fn missing(&self) -> &[String] {
        &self.missing
    }

    /// Returns the settings page, if [`GrantCheck`] made the caller.
    #[must_use]
    pub const fn manage_url(&self) -> Option<&ManageUrl> {
        self.manage_url.as_ref()
    }

    /// Returns the denial as the `details` of an error answer: `missing` and `manageUrl`.
    #[must_use]
    pub fn details(&self) -> BTreeMap<String, Value> {
        let mut details = BTreeMap::from([("missing".to_owned(), json!(self.missing))]);
        if let Some(url) = &self.manage_url {
            details.insert("manageUrl".to_owned(), json!(url.as_str()));
        }
        details
    }
}

impl fmt::Display for GrantRequired {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.missing.is_empty() {
            formatter.write_str("This client has no active connection to the account.")
        } else {
            write!(
                formatter,
                "This connection may not use {}.",
                self.missing.join(", ")
            )
        }
    }
}

impl std::error::Error for GrantRequired {}

impl From<GrantRequired> for ApiError {
    fn from(denial: GrantRequired) -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            GRANT_REQUIRED_CODE,
            denial.to_string(),
        )
        .with_details(denial.details())
        .with_header(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))
    }
}

impl IntoResponse for GrantRequired {
    fn into_response(self) -> Response {
        ApiError::from(self).into_response()
    }
}

/// A [`GrantOwner`] could not look up an account.
///
/// It keeps the error of the adapter as its source. The display text never includes it.
#[derive(Clone, Debug)]
pub struct GrantOwnerError(AdapterError);

impl GrantOwnerError {
    /// Keeps the error of an adapter as the source.
    pub fn new(error: impl Into<Box<dyn Error + Send + Sync>>) -> Self {
        Self(AdapterError::new(error))
    }
}

impl fmt::Display for GrantOwnerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("account lookup failed")
    }
}

impl Error for GrantOwnerError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.0.as_source())
    }
}

/// Finds the account that an OAuth client acts for.
///
/// Implement it over the account table of the product, with the checks for a deleted or blocked
/// account.
pub trait GrantOwner: Send + Sync + 'static {
    /// Returns the owner id that the rows of `client_grants` use, or `None` for an unknown account.
    fn owner_of(
        &self,
        principal: &Principal,
    ) -> impl Future<Output = Result<Option<Uuid>, GrantOwnerError>> + Send;
}

/// What [`GrantCheck::caller`] could not read.
#[derive(Debug, thiserror::Error)]
pub enum GrantReadError {
    /// The [`GrantOwner`] of the product failed.
    #[error("the account of an OAuth client could not be read")]
    Account(#[from] GrantOwnerError),
    /// The [`ClientGrantStore`] failed.
    #[error("the grant of an OAuth client could not be read")]
    Grant(#[from] ClientGrantError),
}

/// Why [`GrantCheck::caller`] refused a principal.
///
/// Its response writes one log line for [`Self::Unavailable`], with the cause. Code that answers in
/// another way has to log it.
#[derive(Debug, thiserror::Error)]
pub enum GrantDenial {
    /// The grant is revoked or expired, or the token names no client. The user can connect the client
    /// again.
    #[error(transparent)]
    GrantRequired(GrantRequired),
    /// The product has no account for the principal, so the client gets the 401 of a dead token. The answer
    /// does not say whether an account was erased.
    #[error("the principal has no account")]
    UnknownAccount,
    /// The account or the grant could not be read, so nobody knows whether the client may go on.
    #[error(transparent)]
    Unavailable(GrantReadError),
}

impl IntoResponse for GrantDenial {
    fn into_response(self) -> Response {
        match self {
            Self::GrantRequired(denial) => denial.into_response(),
            Self::UnknownAccount => AuthRejection::InvalidToken.into_response(),
            Self::Unavailable(error) => identity_unavailable().with_cause(error).into_response(),
        }
    }
}

/// Turns a verified principal into a [`Caller`] with the stored grant of its OAuth client.
///
/// REST uses it through [`check_client_grant`], and MCP through `baukit_mcp::ClientGrantPolicy`.
pub struct GrantCheck<S, O, C = SystemClock> {
    grants: ClientGrantService<S, C>,
    owners: Arc<O>,
    manage_url: ManageUrl,
}

impl<S, O, C: Clone> Clone for GrantCheck<S, O, C> {
    fn clone(&self) -> Self {
        Self {
            grants: self.grants.clone(),
            owners: Arc::clone(&self.owners),
            manage_url: self.manage_url.clone(),
        }
    }
}

impl<S, O, C> fmt::Debug for GrantCheck<S, O, C> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("GrantCheck")
            .field("grants", &self.grants)
            .field("manage_url", &self.manage_url)
            .finish_non_exhaustive()
    }
}

impl<S: ClientGrantStore, O: GrantOwner, C: Clock> GrantCheck<S, O, C> {
    /// Creates the check. Its denials send the user to `manage_url`.
    #[must_use]
    pub const fn new(
        grants: ClientGrantService<S, C>,
        owners: Arc<O>,
        manage_url: ManageUrl,
    ) -> Self {
        Self {
            grants,
            owners,
            manage_url,
        }
    }

    /// Returns the caller behind `principal`.
    ///
    /// A session and an API token need no stored grant and no account lookup. For any other principal
    /// it finds the account and reads the grant, on every call.
    ///
    /// # Errors
    ///
    /// Returns [`GrantDenial::GrantRequired`] for a client without an active grant,
    /// [`GrantDenial::UnknownAccount`] when the product does not know the account, also when the
    /// account went away while the store read or created the grant, and
    /// [`GrantDenial::Unavailable`] when a store fails.
    pub async fn caller(&self, principal: &Principal) -> Result<Caller, GrantDenial> {
        if principal.is_session() || principal.api_token().is_some() {
            return Ok(Caller::from_principal(principal));
        }
        super::client_of(principal).map_err(|error| self.denial(error))?;
        let owner_id = self
            .owners
            .owner_of(principal)
            .await
            .map_err(|error| GrantDenial::Unavailable(error.into()))?
            .ok_or(GrantDenial::UnknownAccount)?;
        match self.grants.caller(owner_id, principal).await {
            Ok(caller) => Ok(caller.with_manage_url(self.manage_url.clone())),
            Err(ClientGrantError::Storage(_)) if self.account_is_gone(principal).await => {
                Err(GrantDenial::UnknownAccount)
            }
            Err(error) => Err(self.denial(error)),
        }
    }

    async fn account_is_gone(&self, principal: &Principal) -> bool {
        matches!(self.owners.owner_of(principal).await, Ok(None))
    }

    fn denial(&self, error: ClientGrantError) -> GrantDenial {
        match error {
            ClientGrantError::Revoked
            | ClientGrantError::Expired
            | ClientGrantError::UnidentifiedClient => GrantDenial::GrantRequired(
                GrantRequired::new(Vec::new(), Some(self.manage_url.clone())),
            ),
            _ => GrantDenial::Unavailable(error.into()),
        }
    }
}

/// Reads the grant of an OAuth client before [`enforce_access`](crate::access::enforce_access)
/// decides, and puts the [`Caller`] into the request extensions.
///
/// Add it inside [`establish_principal`](crate::establish_principal) and outside `enforce_access`. A
/// client without an active grant gets `403 grant_required` on every route behind the layer. A
/// request without a [`Principal`] passes, and `enforce_access` refuses it where a route needs a
/// caller. The layer replaces a `Caller` from an outer layer, so narrow the caller further inside.
///
/// ```
/// use axum::{Router, middleware::from_fn_with_state};
/// use baukit_auth::{
///     AuthState, IdentityVerifier,
///     access::{AccessTable, enforce_access},
///     client_grant::{ClientGrantStore, GrantCheck, GrantOwner, check_client_grant},
///     establish_principal,
/// };
///
/// fn protect<V: IdentityVerifier>(
///     routes: Router,
///     auth: AuthState<V>,
///     check: GrantCheck<impl ClientGrantStore, impl GrantOwner>,
///     table: AccessTable,
/// ) -> Router {
///     routes
///         .route_layer(from_fn_with_state(table, enforce_access))
///         .route_layer(from_fn_with_state(check, check_client_grant))
///         .layer(from_fn_with_state(auth, establish_principal))
/// }
/// ```
pub async fn check_client_grant<S: ClientGrantStore, O: GrantOwner, C: Clock>(
    State(check): State<GrantCheck<S, O, C>>,
    mut request: Request,
    next: Next,
) -> Response {
    let Some(principal) = request.extensions().get::<Principal>().cloned() else {
        return next.run(request).await;
    };
    match check.caller(&principal).await {
        Ok(caller) => {
            request.extensions_mut().insert(caller);
            next.run(request).await
        }
        Err(denial) => denial.into_response(),
    }
}
