import {
  failOnUnexpectedConsole as failOnUnexpectedOutput,
  type ConsoleCheckHooks,
} from '@baukit/telemetry-web/testing';

export type { ConsoleCheckHooks } from '@baukit/telemetry-web/testing';

/** Deprecations that Expo modules log on import. */
const EXPO_DEPRECATIONS: readonly RegExp[] = [];

/**
 * Fails a test that logs an error or a warning, except for the deprecations Expo modules log.
 * Call it once from a `setupFilesAfterEnv` file.
 */
export function failOnUnexpectedConsole(hooks: ConsoleCheckHooks): void {
  failOnUnexpectedOutput(hooks, EXPO_DEPRECATIONS);
}
