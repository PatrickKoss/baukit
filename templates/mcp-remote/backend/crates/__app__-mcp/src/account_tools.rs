use baukit_auth::client_grant::GrantOwner;
use baukit_mcp::{CancellationToken, Principal, ScopedTool, ToolError, ToolService};
use serde_json::Value;

use {{ context.app_crate }}_api::{AccountScopeError, AccountScopes};

/// Runs each call of `T` in the scope of its account, as `account_layers` does for a route.
///
/// A tool that writes through `begin_fenced_write` then stores nothing for an erased account, and an
/// erased account gets `profile_erased` before the tool starts.
pub struct AccountTools<T, U> {
    tools: T,
    accounts: AccountScopes<U>,
}

impl<T, U> AccountTools<T, U> {
    #[must_use]
    pub const fn new(tools: T, accounts: AccountScopes<U>) -> Self {
        Self { tools, accounts }
    }
}

impl<T: ToolService, U: GrantOwner> ToolService for AccountTools<T, U> {
    fn tools(&self) -> Vec<ScopedTool> {
        self.tools.tools()
    }

    async fn call(
        &self,
        principal: &Principal,
        name: &str,
        arguments: Value,
        cancellation: CancellationToken,
    ) -> Result<Value, ToolError> {
        let call = self.tools.call(principal, name, arguments, cancellation);
        self.accounts
            .run(principal.verified_identity(), principal.caller(), call)
            .await
            .map_err(|error| refusal(&error))?
    }
}

fn refusal(error: &AccountScopeError) -> ToolError {
    if error.is_erased() {
        return ToolError::new("profile_erased", "The profile has been erased");
    }
    tracing::warn!(
        error = %baukit_core::error_text::error_without_values(error),
        "an MCP tool call could not read its account"
    );
    ToolError::new("service_unavailable", "The account is unavailable")
}
