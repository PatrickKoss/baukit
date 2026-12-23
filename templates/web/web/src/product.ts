export const PRODUCT_NAME = '{{ context.app_name }}';
{% if context.auth_enabled %}/** Whether people may create an account, `[auth] open_registration` in `baukit.toml`. */
export const SIGN_IN = { openRegistration: {{ "true" if context.open_registration else "false" }} };
{% endif %}