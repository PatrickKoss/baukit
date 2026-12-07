import eslintReact from '@eslint-react/eslint-plugin';
import reactNative from '@react-native/eslint-plugin';
import expo from 'eslint-plugin-expo';
import { baukitPlugin } from './plugin.js';

export const reactAppRules = {
  plugins: { '@eslint-react': eslintReact },
  rules: {
    '@eslint-react/dom-no-missing-button-type': 'error',
    '@eslint-react/jsx-no-key-after-spread': 'error',
    '@eslint-react/no-forward-ref': 'error',
    'react-hooks/no-deriving-state-in-effects': 'error',
  },
};

export const reactNativeRules = {
  plugins: { '@react-native': reactNative, baukit: baukitPlugin },
  rules: {
    '@react-native/no-deep-imports': 'error',
    '@react-native/platform-colors': 'error',
    'baukit/no-cast-env': 'error',
  },
};

export const boxShadowRules = {
  plugins: { expo },
  rules: { 'expo/prefer-box-shadow': 'error' },
};
