//! The scope in which every route and every MCP tool call of an account runs.

use std::{pin::Pin, sync::Arc};

use axum::{
    Extension, Router,
    extract::{Request, State},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use baukit_auth::{
    Principal,
    access::Caller,
    client_grant::{GrantOwner, GrantOwnerError},
};
use baukit_data_subject::consent::record_global_privacy_control;
use baukit_erasure::{
    ErasureError, FeedScope, PostgresErasureStore, WriteFence, reject_fenced_subject,
    with_security_feed, with_write_fence,
};
use baukit_http::ApiError;
use thiserror::Error;

use crate::{ApiPorts, ApiState, REPOSITORY_RETRY_AFTER};

/// Why a call for an account did not start.
#[derive(Debug, Error)]
pub enum AccountScopeError {
    #[error(transparent)]
    Erasure(#[from] ErasureError),
    #[error("the account could not be read")]
    Account(#[from] GrantOwnerError),
}

impl AccountScopeError {
    /// Whether the account is erased, so a retry cannot help.
    #[must_use]
    pub const fn is_erased(&self) -> bool {
        matches!(self, Self::Erasure(ErasureError::ProfileErased))
    }
}

impl IntoResponse for AccountScopeError {
    fn into_response(self) -> Response {
        match self {
            Self::Erasure(error) => error.into_response(),
            Self::Account(error) => ApiError::unavailable(REPOSITORY_RETRY_AFTER)
                .service_wide()
                .with_cause(error)
                .into_response(),
        }
    }
}

/// Opens the scope of an account: `begin_fenced_write` passes the erasure fence of its subject, and
/// its security events also land in its activity feed.
pub struct AccountScopes<U> {
    users: Arc<U>,
    erasures: PostgresErasureStore,
}

impl<U> Clone for AccountScopes<U> {
    fn clone(&self) -> Self {
        Self {
            users: Arc::clone(&self.users),
            erasures: self.erasures.clone(),
        }
    }
}

impl<U: GrantOwner> AccountScopes<U> {
    #[must_use]
    pub const fn new(users: Arc<U>, erasures: PostgresErasureStore) -> Self {
        Self { users, erasures }
    }

    /// Runs `work` in the scope of `principal`. A `caller` without a stored credential writes no
    /// copies to the feed.
    ///
    /// The scope belongs to the task. Work that `work` spawns on another task runs without it, and
    /// `begin_fenced_write` fails there.
    /// `work` lives on the heap, so a large one does not grow the stack of its callers.
    ///
    /// # Errors
    ///
    /// [`AccountScopeError`] when the account is erased or cannot be read. `work` then never runs.
    pub fn run<F: Future>(
        &self,
        principal: &Principal,
        caller: Option<&Caller>,
        work: F,
    ) -> impl Future<Output = Result<F::Output, AccountScopeError>> {
        self.run_pinned(principal, caller, Box::pin(work))
    }

    async fn run_pinned<F: Future>(
        &self,
        principal: &Principal,
        caller: Option<&Caller>,
        work: Pin<Box<F>>,
    ) -> Result<F::Output, AccountScopeError> {
        let (subject, authenticated_at) = (principal.subject(), principal.authenticated_at());
        reject_fenced_subject(&self.erasures, subject, authenticated_at).await?;
        let fence = WriteFence::new(self.erasures.clone(), subject, authenticated_at);
        let Some(via) = caller.and_then(Caller::via) else {
            return Ok(with_write_fence(fence, work).await);
        };
        let account = self.users.owner_of(principal).await?;
        let account = account.ok_or(ErasureError::ProfileErased)?;
        let feed = FeedScope::new(account, via, fence.clone());
        Ok(with_write_fence(fence, with_security_feed(feed, work)).await)
    }
}

impl<P: ApiPorts> ApiState<P> {
    /// The scopes of the accounts that this state serves.
    #[must_use]
    pub fn account_scopes(&self) -> AccountScopes<P::Users> {
        let users = Arc::clone(self.users.repository());
        AccountScopes::new(users, self.erasure.service.store().clone())
    }
}

async fn account_scope<P: ApiPorts>(
    State(state): State<ApiState<P>>,
    principal: Principal,
    caller: Option<Extension<Caller>>,
    request: Request,
    next: Next,
) -> Result<Response, AccountScopeError> {
    let caller = caller.as_ref().map(|Extension(caller)| caller);
    let accounts = state.account_scopes();
    accounts.run(&principal, caller, next.run(request)).await
}

/// Records the privacy signal and rejects erased accounts. Every route that serves an account
/// needs these layers, including routes merged outside `routes`.
pub fn account_layers<P: ApiPorts, S: Clone + Send + Sync + 'static>(
    router: Router<S>,
    state: &ApiState<P>,
) -> Router<S> {
    let scope = middleware::from_fn_with_state(state.clone(), account_scope::<P>);
    let privacy_signal = middleware::from_fn_with_state(
        state.consent.clone(),
        record_global_privacy_control::<P::Consent>,
    );
    router.route_layer(privacy_signal).route_layer(scope)
}
