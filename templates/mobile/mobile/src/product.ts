export const PRODUCT_NAME = '{{ context.app_name }}';
/** The realm's mobile client, `[auth] mobile_client_id` in `baukit.toml`. */
export const MOBILE_OIDC_CLIENT_ID = '{{ context.mobile_client_id }}';
/** The Keycloak realm the lab API trusts. Name the shared realm here when products share sign-in. */
export const LAB_REALM = '{{ context.app_name }}';
/**
 * The `EXPO_PUBLIC_*` variables that a build with `APP_VARIANT` takes from the shell, besides the
 * API URL and the lab sign-in. It drops all others and every value from a `.env` file.
 */
export const VARIANT_PUBLIC_INPUTS = [
  'EXPO_PUBLIC_REVENUECAT_IOS_API_KEY',
  'EXPO_PUBLIC_REVENUECAT_ANDROID_API_KEY',
  'EXPO_PUBLIC_REVENUECAT_OFFERING_ID',
  'EXPO_PUBLIC_IMPRINT_URL',
  'EXPO_PUBLIC_PRIVACY_POLICY_URL',
  'EXPO_PUBLIC_TERMS_URL',
  'EXPO_PUBLIC_ACCESSIBILITY_URL',
{% if context.pwa and not context.web %}  'EXPO_PUBLIC_POSTHOG_HOST',
  'EXPO_PUBLIC_MEDIA_ORIGIN',
  'EXPO_PUBLIC_SUITE_HUB_API_URL',
{% endif %}];
{% if context.auth_enabled %}/** Whether people may create an account, `[auth] open_registration` in `baukit.toml`. */
export const SIGN_IN = { openRegistration: {{ "true" if context.open_registration else "false" }} };
/** The OIDC callback path after `<scheme>://`, `[auth] mobile_redirect_path` in `baukit.toml`. */
export const OIDC_REDIRECT_PATH = '{{ context.mobile_redirect_path }}';
{% endif %}