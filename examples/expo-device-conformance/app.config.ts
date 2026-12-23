import type { ExpoConfig } from 'expo/config';

const config: ExpoConfig = {
  name: 'Baukit Device Conformance',
  slug: 'baukit-device-conformance',
  version: '0.0.0',
  scheme: 'baukit-conformance',
  orientation: 'default',
  userInterfaceStyle: 'automatic',
  android: {
    package: 'dev.baukit.deviceconformance',
  },
  ios: {
    bundleIdentifier: 'dev.baukit.deviceconformance',
    supportsTablet: true,
  },
  plugins: [
    // iOS 27 ends an app built with its SDK at launch without scenes, and Expo 57 leaves them off:
    // https://docs.expo.dev/versions/v57.0.0/sdk/build-properties/
    ['expo-build-properties', { ios: { enableSceneSupport: true } }],
  ],
};

export default config;
