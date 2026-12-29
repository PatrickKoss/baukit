import { spawnSync } from 'node:child_process';

import { playwrightProgram } from './keycloak-theme-product.mjs';

const program = playwrightProgram(new URL('../', import.meta.url));
const { error, status } = spawnSync(process.execPath, [program, 'install', 'chromium'], {
  stdio: 'inherit',
});
if (error) throw error;
process.exitCode = status ?? 1;
