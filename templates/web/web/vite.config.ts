import react from '@vitejs/plugin-react';
import { defineConfig } from 'vite';

import { PAYMENT_PROVIDER, policyOrigins, RUNTIME_DEFAULTS } from './csp/origins.ts';
import { contentSecurityPolicyPlugin } from './csp/vite-plugin.ts';

const FONT_FILE = /\.(?:woff2?|ttf|otf)$/iu;

export default defineConfig({
  plugins: [
    react(),
    contentSecurityPolicyPlugin({
      styles: 'files',
{% if context.auth_clerk %}      blobWorkers: true,
{% endif %}      origins: policyOrigins,
      payment: PAYMENT_PROVIDER,
      runtimeDefaults: RUNTIME_DEFAULTS,
    }),
  ],
  build: {
    // The policy blocks fonts in `data:` URLs. `undefined` keeps Vite's size limit for other assets.
    assetsInlineLimit: (file) => (FONT_FILE.test(file) ? false : undefined),
  },
  server: {
    port: {{ context.web_port }},
  },
{% if context.web_preview_declared %}  preview: {
    port: {{ context.web_preview_port }},
  },
{% endif %}});
