type TestHook = (check: () => void) => unknown;

export interface ConsoleCheckHooks {
  readonly afterEach: TestHook;
  readonly afterAll: TestHook;
}

/** The console methods a test must not reach without a spy. */
const CHECKED = ['error', 'warn'] as const;

/**
 * Fails a test that logs an error or a warning. Call it once in the test setup file with the test
 * runner's hooks. A test that expects output replaces the method with a spy. `allowed` lists
 * messages no test can prevent.
 */
export function failOnUnexpectedConsole(
  { afterEach, afterAll }: ConsoleCheckHooks,
  allowed: readonly RegExp[] = [],
): void {
  const unexpected: string[] = [];
  for (const method of CHECKED) {
    console[method] = (...values: readonly unknown[]): void => {
      const message = values.map(String).join(' ');
      if (allowed.some((pattern) => pattern.test(message))) return;
      unexpected.push(`console.${method}: ${message}`);
    };
  }
  const check = (): void => {
    const found = unexpected.splice(0);
    if (found.length > 0) throw new Error(`Unexpected console output:\n${found.join('\n')}`);
  };
  afterEach(check);
  afterAll(check);
}
