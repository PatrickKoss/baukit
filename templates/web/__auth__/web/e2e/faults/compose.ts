import { spawnSync } from 'node:child_process';
import { resolve } from 'node:path';

const composeFile = resolve(process.env['E2E_TRACE_COMPOSE_FILE'] ?? '../compose.yaml');

/** Runs `docker compose <args>` against the product's compose file and throws on failure. */
export function compose(...args: readonly string[]): void {
  const result = spawnSync('docker', ['compose', '-f', composeFile, ...args], { encoding: 'utf8' });
  if (result.error !== undefined) {
    throw result.error;
  }
  if (result.status !== 0) {
    throw new Error(`docker compose ${args.join(' ')} exited ${String(result.status)}:\n${result.stderr}`);
  }
}
