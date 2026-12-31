import type { FetchImplementation } from './index.js';

const sentCounts = new WeakMap<object, number>();

/**
 * Runs one fetch and remembers how often it handed its request to the transport. Two fetches can fail with
 * one error object, such as that of a shared token refresh. The higher count stays.
 */
export async function countingSends<Settings extends { readonly transport: FetchImplementation }>(
  settings: Settings,
  work: (settings: Settings) => Promise<Response>,
): Promise<Response> {
  let count = 0;
  const transport: FetchImplementation = (input, init) => {
    count += 1;
    return settings.transport(input, init);
  };
  try {
    return await work({ ...settings, transport });
  } catch (error) {
    if (typeof error === 'object' && error !== null) {
      sentCounts.set(error, Math.max(count, sentCounts.get(error) ?? 0));
    }
    throw error;
  }
}

/**
 * How often a failed fetch of this package handed its request to the transport. 0 proves that nothing
 * left the device. With 2 or more, an earlier try can have worked although the last one was refused.
 * `undefined` means that the error comes from somewhere else, for example from reading the body.
 */
export function requestsSent(error: unknown): number | undefined {
  return typeof error === 'object' && error !== null ? sentCounts.get(error) : undefined;
}
