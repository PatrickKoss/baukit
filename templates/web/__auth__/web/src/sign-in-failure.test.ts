import { expect, it, vi } from 'vitest';

type Listener = (failure: Error) => void;

const app = vi.hoisted(() => ({ listeners: [] as Listener[], captureError: vi.fn() }));
vi.mock('./auth', () => ({
  authClient: { subscribeFailure: (listener: Listener) => app.listeners.push(listener) },
}));
vi.mock('./telemetry', () => ({
  createAppTelemetry: () => ({ captureError: app.captureError }),
}));

it('reports a failure that the sign-in client hides behind its retries', async () => {
  await import('./api');
  const failure = new Error('unexpected');
  for (const listener of app.listeners) listener(failure);
  expect(app.captureError.mock.calls).toEqual([[failure, { componentName: 'SignIn' }]]);
});
