import react from '@vitejs/plugin-react';
import { defineConfig } from 'vite';

import { PAYMENT_PROVIDER, policyOrigins, RUNTIME_DEFAULTS } from './csp/origins.ts';
import { contentSecurityPolicyPlugin } from './csp/vite-plugin.ts';

export default defineConfig({
  plugins: [
    react(),
    contentSecurityPolicyPlugin({
      styles: 'files',
      origins: policyOrigins,
      payment: PAYMENT_PROVIDER,
      runtimeDefaults: RUNTIME_DEFAULTS,
    }),
  ],
  server: {
    port: {{ context.web_port }},
  },
{% if context.web_preview_declared %}  preview: {
    port: {{ context.web_preview_port }},
  },
{% endif %}});
