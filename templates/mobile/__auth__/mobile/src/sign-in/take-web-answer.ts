{% if context.auth_oidc and context.pwa and not context.web %}import { Platform } from 'react-native';

import { webSessionEnvironment } from './web-address';

if (Platform.OS === 'web') webSessionEnvironment();
{% elif context.pwa and not context.web %}export {};
{% endif %}