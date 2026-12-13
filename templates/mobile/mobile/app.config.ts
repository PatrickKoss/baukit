import { buildVariantFrom, withBuildVariant } from '@baukit/api-runtime/build-variant';
import type { ConfigContext, ExpoConfig } from 'expo/config';

import privacyManifest from './privacy-manifest.json';
import { LAB_REALM, MOBILE_OIDC_CLIENT_ID, PRODUCT_NAME } from './src/product.ts';

const configuredApiUrl: unknown = process.env['EXPO_PUBLIC_API_URL'];
const isQaBuild = process.env['BAUKIT_QA_BUILD'] === '1';
const buildVariant = buildVariantFrom(process.env, {
  productName: PRODUCT_NAME,
  oidcClientId: MOBILE_OIDC_CLIENT_ID,
  labRealm: LAB_REALM,
});

function environmentText(name: string): string {
  const value: unknown = process.env[name];
  return typeof value === 'string' ? value : '';
}

const revenueCat = {
  iosApiKey: environmentText('EXPO_PUBLIC_REVENUECAT_IOS_API_KEY'),
  androidApiKey: environmentText('EXPO_PUBLIC_REVENUECAT_ANDROID_API_KEY'),
  offeringId: environmentText('EXPO_PUBLIC_REVENUECAT_OFFERING_ID'),
};

const baseConfig = ({ config }: ConfigContext): ExpoConfig => ({
  ...config,
  name: PRODUCT_NAME,
  slug: PRODUCT_NAME,
  scheme: PRODUCT_NAME,
  version: '0.1.0',
  orientation: 'portrait',
  userInterfaceStyle: 'automatic',
  experiments: { typedRoutes: true },
  plugins: [
    ...(config.plugins ?? []),
    ...(isQaBuild ? ['./plugins/with-qa-local-network.cjs'] : []),
    // iOS 27 ends an app built with its SDK at launch without scenes, and Expo 57 leaves them off:
    // https://docs.expo.dev/versions/v57.0.0/sdk/build-properties/
    ['expo-build-properties', { ios: { enableSceneSupport: true } }],
    ['./plugins/with-data-protection.cjs', { cleartextTraffic: isQaBuild }],
  ],
  extra: {
    ...(typeof configuredApiUrl === 'string' ? { apiBaseUrl: configuredApiUrl } : {}),
    revenueCat,
  },
  ios: {
    bundleIdentifier: `dev.baukit.${PRODUCT_NAME}`,
    supportsTablet: true,
    privacyManifests: privacyManifest,
  },
  android: {
    package: `dev.baukit.${PRODUCT_NAME.replaceAll('-', '_')}`,
  },
{% if context.pwa and not context.web %}  web: { ...config.web, bundler: 'metro', output: 'single' },
{% endif %}});

export default (context: ConfigContext): ExpoConfig =>
  buildVariant === undefined
    ? baseConfig(context)
    : withBuildVariant(baseConfig(context), buildVariant, {});
