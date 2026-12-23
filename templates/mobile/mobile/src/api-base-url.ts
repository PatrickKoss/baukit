import Constants from 'expo-constants';
{% if context.pwa and not context.web %}import { Platform } from 'react-native';
{% endif %}
const configuredBaseUrl: unknown = Constants.expoConfig?.extra?.['apiBaseUrl'];
const defaultBaseUrl = __DEV__ ? 'http://localhost:{{ context.api_host_port }}' : '';
{% if context.pwa and not context.web %}const buildBaseUrl =
  typeof configuredBaseUrl === 'string' ? configuredBaseUrl : defaultBaseUrl;

/**
 * The API of this build. Development falls back to the local API, and a web export to its own origin.
 * A native production build without `EXPO_PUBLIC_API_URL` has no API and fails when it starts.
 */
export const apiBaseUrl: string =
  buildBaseUrl === '' && Platform.OS === 'web' ? window.location.origin : buildBaseUrl;
{% else %}
/**
 * The API of this build. Development falls back to the local API. A production build without
 * `EXPO_PUBLIC_API_URL` has no API and fails when it starts.
 */
export const apiBaseUrl: string =
  typeof configuredBaseUrl === 'string' ? configuredBaseUrl : defaultBaseUrl;
{% endif %}