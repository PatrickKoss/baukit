import { expect, it } from 'vitest';

it('is online in the network namespace of the browser suites', () => {
  expect(navigator.onLine).toBe(true);
});

it('fails a request to an outside address at once', async () => {
  const signal = AbortSignal.timeout(2_000);
  await expect(fetch('http://203.0.113.9/', { signal })).rejects.toThrow(TypeError);
});
