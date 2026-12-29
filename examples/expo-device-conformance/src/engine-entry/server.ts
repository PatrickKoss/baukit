const SERVER_URL = 'http://127.0.0.1:18080';

export interface TestServer {
  /** Resolves when the server answers, which a silent one never does. */
  readonly waitForStart: (signal: AbortSignal) => Promise<string>;
  /** The server prints the request, so the reason of a failure is in the output of the run. */
  readonly printResult: (text: string) => Promise<void>;
}

export function connectTestServer(fetch: typeof globalThis.fetch): TestServer {
  return {
    waitForStart: async (signal) => {
      const response = await fetch(`${SERVER_URL}/start`, { signal });
      if (!response.ok) throw new Error(`the test server answered ${String(response.status)}`);
      return response.text();
    },
    printResult: async (text) => {
      await fetch(`${SERVER_URL}/result?${encodeURIComponent(text)}`);
    },
  };
}
