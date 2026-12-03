import { policySlot, type PolicyOrigins } from '@baukit/csp';

{% if context.auth_enabled %}import { PRODUCT_NAME } from '../src/product.ts';
{% endif %}import type { PaymentProvider } from './vite-plugin.ts';
import type { RuntimeEnv } from './runtime-values.ts';

{% if context.auth_enabled %}const LOCAL_ISSUER = `http://localhost:{{ context.keycloak_host_port }}/realms/${PRODUCT_NAME}`;

{% endif %}/**
 * The policy's runtime slots and the vendor origins that are the same in every environment. The
 * build writes them into `csp-template.txt` and the image fills the slots at start.
 */
{% if context.auth_enabled and not context.auth_oidc %}export function policyOrigins(mode: string): PolicyOrigins {
{% else %}export function policyOrigins(): PolicyOrigins {
{% endif %}  return {
    api: policySlot('API_URL'),
{% if context.auth_oidc %}    issuer: policySlot('OIDC_ISSUER'),
{% elif context.auth_enabled %}    // Production builds drop the local Keycloak adapter, so its issuer stays out.
    issuer: mode === 'production' ? undefined : policySlot('LOCAL_OIDC_ISSUER'),
{% endif %}    analytics: policySlot('POSTHOG_HOST'),
    media: policySlot('MEDIA_ORIGIN'),
    suiteHub: policySlot('SUITE_HUB_API_URL'),
{% if context.auth_clerk %}    vendorConnect: [policySlot('CLERK_PUBLISHABLE_KEY')],
    vendorImages: ['https://img.clerk.com'],
{% elif context.auth_workos %}    vendorConnect: ['https://api.workos.com'],
{% endif %}  };
}

/**
 * What `vite dev` and `vite preview` serve when neither `BAUKIT_WEB_<NAME>` nor `VITE_<NAME>` is set.
 * The image never reads these.
 */
export const RUNTIME_DEFAULTS: RuntimeEnv = {
  API_URL: 'http://localhost:{{ context.api_host_port }}',
{% if context.auth_oidc %}  OIDC_ISSUER: LOCAL_ISSUER,
{% elif context.auth_enabled %}  LOCAL_OIDC_ISSUER: LOCAL_ISSUER,
{% endif %}};

/**
 * Set this when the app embeds a payment provider's hosted fields, for example
 * `{ providerFrames: ['https://fields.provider.example'] }`. See the baukit compliance guide.
 */
export const PAYMENT_PROVIDER: PaymentProvider | undefined = undefined;
