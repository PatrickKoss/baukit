import {
  failOnUnexpectedConsole as failOnUnexpectedOutput,
  type ConsoleCheckHooks,
} from '@baukit/telemetry-web/testing';

export type { ConsoleCheckHooks } from '@baukit/telemetry-web/testing';

/**
 * React Native's `VirtualizedList` sets its own state from a timer. A test that waits for something
 * else at that moment cannot wrap the update in `act`.
 * https://github.com/facebook/react-native/blob/v0.86.3/packages/virtualized-lists/Lists/VirtualizedList.js
 */
const VIRTUALIZED_LIST_TIMER =
  /^An update to %s inside a test was not wrapped in act\([\s\S]* VirtualizedList$/u;

/**
 * Fails a test that logs an error or a warning, except for React's `act` warning about the timer
 * of `VirtualizedList`. Call it once from a `setupFilesAfterEnv` file. `allowed` lists more
 * messages no test can prevent.
 */
export function failOnUnexpectedConsole(
  hooks: ConsoleCheckHooks,
  allowed: readonly RegExp[] = [],
): void {
  failOnUnexpectedOutput(hooks, [VIRTUALIZED_LIST_TIMER, ...allowed]);
}
