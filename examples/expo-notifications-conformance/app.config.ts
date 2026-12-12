import type { ExpoConfig } from 'expo/config';

const config: ExpoConfig = {
  name: 'Baukit Notifications Conformance',
  slug: 'baukit-notifications-conformance',
  version: '0.0.0',
  orientation: 'portrait',
  userInterfaceStyle: 'automatic',
  android: {
    package: 'dev.baukit.notificationsconformance',
  },
  ios: {
    bundleIdentifier: 'dev.baukit.notificationsconformance',
    supportsTablet: true,
  },
  plugins: [
    // iOS 27 ends an app built with its SDK at launch without scenes, and Expo 57 leaves them off:
    // https://docs.expo.dev/versions/v57.0.0/sdk/build-properties/
    ['expo-build-properties', { ios: { enableSceneSupport: true } }],
  ],
};

export default config;
