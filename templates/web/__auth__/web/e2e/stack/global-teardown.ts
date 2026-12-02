import { checkTraces, spawnRun, traceCheckFromEnv } from './trace-check';

/** Fails the run when a trace the backend wrote during it breaks its TLA+ model. */
export default function globalTeardown(): void {
  const check = traceCheckFromEnv(process.env);
  if (check === undefined) {
    return;
  }
  process.stdout.write(`${checkTraces(check, spawnRun)}\n`);
}
