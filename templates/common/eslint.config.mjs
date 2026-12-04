{% if context.web or context.mobile %}import { library } from './{{ "web" if context.web else "mobile" }}/node_modules/@baukit/eslint-config/index.js';

// For files outside the client packages. `baukit-lint-audit` lints them.
export default library({
  root: import.meta.dirname,
  browserFiles: ['keycloak/**', 'scripts/*.browser.mjs'],
});
{% endif %}