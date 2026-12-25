use baukit_config::{ConfigLoader, Environment, LoadError};

const PRODUCT: &str = "{{ context.app_name }}";

pub fn config_loader(environment: Environment) -> Result<ConfigLoader, LoadError> {
{% if context.platform or context.auth_enabled %}    let loader = ConfigLoader::new(PRODUCT, environment)?;
{% if context.platform %}    let loader = loader.environment_collection("platform.standalone_default.features");
{% endif %}{% if context.auth_enabled %}    let loader = loader
        .environment_collection("auth.authorized_parties")
        .environment_collection("auth.first_party_clients")
        .environment_collection("auth.browser_session.redirect_uris")
        .environment_collection("consent.purposes")
        .environment_collection("consent.exempt_purposes")
        .environment_collection("consent.global_privacy_control_purposes");
{% if context.mobile %}    let loader = loader.allow_outside_local(
        "auth.allow_missing_azp",
        "the native app sends no Origin, so Clerk leaves azp out of its tokens",
    );
{% endif %}{% endif %}{% if context.mcp %}    let loader = loader
        .environment_collection("mcp.allowed_hosts")
        .environment_collection("mcp.allowed_origins")
        .environment_collection("mcp.oauth_client_ids")
        .environment_collection("mcp.required_scopes");
{% endif %}    Ok(loader)
{% else %}    ConfigLoader::new(PRODUCT, environment)
{% endif %}}
