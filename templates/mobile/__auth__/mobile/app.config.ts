import {
  type BuildVariant,
  buildVariantFrom,
  isolateVariantEnvironment,
  withBuildVariant,
} from '@baukit/api-runtime/build-variant';
import type { ConfigContext, ExpoConfig } from 'expo/config';

import packageJson from './package.json';
import privacyManifest from './privacy-manifest.json';
import {
  LAB_REALM,
  MOBILE_OIDC_CLIENT_ID,
{% if context.auth_workos %}  OIDC_REDIRECT_PATH,
{% endif %}  PRODUCT_NAME,
  VARIANT_PUBLIC_INPUTS,
} from './src/product.ts';

isolateVariantEnvironment(process.env, { publicInputs: VARIANT_PUBLIC_INPUTS });

const configuredApiUrl: unknown = process.env['EXPO_PUBLIC_API_URL'];
const configuredKey: unknown = process.env['EXPO_PUBLIC_CLERK_PUBLISHABLE_KEY'];
{% if context.auth_oidc %}const configuredIssuer: unknown = process.env['EXPO_PUBLIC_OIDC_ISSUER'];
const configuredClientId: unknown = process.env['EXPO_PUBLIC_OIDC_CLIENT_ID'];
const configuredAudience: unknown = process.env['EXPO_PUBLIC_OIDC_AUDIENCE'];
const configuredResource: unknown = process.env['EXPO_PUBLIC_OIDC_RESOURCE'];
const configuredScopes: unknown = process.env['EXPO_PUBLIC_OIDC_SCOPES'];
{% endif %}{% if not context.auth_oidc %}const configuredLocalIssuer: unknown = process.env['EXPO_PUBLIC_LOCAL_OIDC_ISSUER'];
{% endif %}
const isQaBuild = process.env['BAUKIT_QA_BUILD'] === '1';
const buildVariant = buildVariantFrom(process.env, {
  productName: PRODUCT_NAME,
  oidcClientId: MOBILE_OIDC_CLIENT_ID,
  labRealm: LAB_REALM,
});
{% if not context.auth_oidc %}const localSignInBuild =
  buildVariant === undefined && (process.env.NODE_ENV !== 'production' || isQaBuild);
{% endif %}
function environmentText(name: string): string {
  const value: unknown = process.env[name];
  return typeof value === 'string' ? value : '';
}

const revenueCat = {
  iosApiKey: environmentText('EXPO_PUBLIC_REVENUECAT_IOS_API_KEY'),
  androidApiKey: environmentText('EXPO_PUBLIC_REVENUECAT_ANDROID_API_KEY'),
  offeringId: environmentText('EXPO_PUBLIC_REVENUECAT_OFFERING_ID'),
};

const legal = {
  imprint: environmentText('EXPO_PUBLIC_IMPRINT_URL'),
  privacyPolicy: environmentText('EXPO_PUBLIC_PRIVACY_POLICY_URL'),
  terms: environmentText('EXPO_PUBLIC_TERMS_URL'),
  accessibility: environmentText('EXPO_PUBLIC_ACCESSIBILITY_URL'),
};

const baseConfig = ({ config }: ConfigContext): ExpoConfig => ({
  ...config,
  name: PRODUCT_NAME,
  slug: PRODUCT_NAME,
  scheme: PRODUCT_NAME,
  version: packageJson.version,
  orientation: 'portrait',
  userInterfaceStyle: 'automatic',
  experiments: { typedRoutes: true },
  plugins: [
    ...(config.plugins ?? []),
{% if context.auth_clerk %}    ['@clerk/expo', { appleSignIn: false }],
{% endif %}    ...(isQaBuild ? ['./plugins/with-qa-local-network.cjs'] : []),
    // iOS 27 ends an app built with its SDK at launch without scenes, and Expo 57 leaves them off:
    // https://docs.expo.dev/versions/v57.0.0/sdk/build-properties/
    ['expo-build-properties', { ios: { enableSceneSupport: true } }],
    ['./plugins/with-data-protection.cjs', { cleartextTraffic: isQaBuild }],
    './plugins/with-fresh-start-link.cjs',
  ],
  extra: {
    ...(typeof configuredApiUrl === 'string' ? { apiBaseUrl: configuredApiUrl } : {}),
    revenueCat,
    legal,
    clerkPublishableKey: typeof configuredKey === 'string' ? configuredKey : '',
    ...(isQaBuild && buildVariant === undefined ? { qaSessionBootstrap: true } : {}),
{% if not context.auth_oidc %}    ...(localSignInBuild &&
    typeof configuredLocalIssuer === 'string' &&
    configuredLocalIssuer !== ''
      ? { localOidcIssuer: configuredLocalIssuer }
      : {}),
{% endif %}{% if context.auth_oidc %}    oidcIssuer:
      typeof configuredIssuer === 'string'
        ? configuredIssuer
        : `http://localhost:{{ context.keycloak_host_port }}/realms/${PRODUCT_NAME}`,
    oidcClientId:
      typeof configuredClientId === 'string' ? configuredClientId : MOBILE_OIDC_CLIENT_ID,
{% if context.pwa and not context.web %}    oidcWebClientId: environmentText('EXPO_PUBLIC_OIDC_WEB_CLIENT_ID') || `${PRODUCT_NAME}-web`,
{% endif %}{% elif context.auth_workos %}    workosClientId: environmentText('EXPO_PUBLIC_WORKOS_CLIENT_ID'),
    workosApiHostname: environmentText('EXPO_PUBLIC_WORKOS_API_HOSTNAME') || 'api.workos.com',
    workosRedirectUri:
      environmentText('EXPO_PUBLIC_WORKOS_REDIRECT_URI') ||
      `${PRODUCT_NAME}://${OIDC_REDIRECT_PATH}`,
{% endif %}{% if context.auth_oidc %}    oidcAudience: typeof configuredAudience === 'string' ? configuredAudience : undefined,
    oidcResource: typeof configuredResource === 'string' ? configuredResource : undefined,
    oidcScopes: typeof configuredScopes === 'string' ? configuredScopes : undefined,
    oidcOfflineAccess: process.env['EXPO_PUBLIC_OIDC_OFFLINE_ACCESS'] !== 'false',
{% endif %}  },
  ios: {
    bundleIdentifier: `dev.baukit.${PRODUCT_NAME}`,
    supportsTablet: true,
    privacyManifests: privacyManifest,
  },
  android: { package: `dev.baukit.${PRODUCT_NAME.replaceAll('-', '_')}` },
{% if context.pwa and not context.web %}  web: { ...config.web, bundler: 'metro', output: 'single' },
{% endif %}});

{% if context.auth_oidc %}function labSignIn(build: BuildVariant): Record<string, unknown> {
  return { oidcIssuer: build.oidcIssuer, oidcClientId: build.oidcClientId };
}
{% else %}function labSignIn(build: BuildVariant): Record<string, unknown> {
  return { labOidcIssuer: build.oidcIssuer, labOidcClientId: build.oidcClientId };
}
{% endif %}
export default (context: ConfigContext): ExpoConfig =>
  buildVariant === undefined
    ? baseConfig(context)
    : withBuildVariant(baseConfig(context), buildVariant, labSignIn(buildVariant));
