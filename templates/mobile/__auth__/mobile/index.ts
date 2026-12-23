{% if context.auth_oidc and context.pwa and not context.web %}import '@expo/metro-runtime';
import './src/sign-in/take-web-answer';
import 'expo-router/entry';
{% endif %}