import { rmSync } from 'node:fs';

import { storageStatePath } from './saved-state';
import { checkTraces, spawnRun, traceCheckFromEnv } from './trace-check';

/** Cleans up the saved browser state and fails the run when a backend trace breaks its TLA+ model. */
export default function globalTeardown(): void {
  rmSync(storageStatePath, { force: true });
  const check = traceCheckFromEnv(process.env);
  if (check === undefined) {
    return;
  }
  process.stdout.write(`${checkTraces(check, spawnRun)}\n`);
}
