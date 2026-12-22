import { checkTraces, spawnRun, traceCheckFromEnv } from './trace-check';

/** Fails the run when a backend trace breaks its TLA+ model. */
export default function globalTeardown(): void {
  const check = traceCheckFromEnv(process.env);
  if (check === undefined) {
    return;
  }
  process.stdout.write(`${checkTraces(check, spawnRun)}\n`);
}
