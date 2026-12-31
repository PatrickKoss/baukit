import { expect, it, jest } from '@jest/globals';

type Listener = (failure: Error) => void;

const mockListeners: Listener[] = [];
const mockCaptureError = jest.fn();
jest.mock('./auth', () => ({
  authClient: { subscribeFailure: (listener: Listener) => mockListeners.push(listener) },
}));
jest.mock('./telemetry', () => ({
  createAppTelemetry: () => ({ captureError: mockCaptureError }),
}));

it('reports a failure that the sign-in client hides behind its retries', () => {
  jest.requireActual('./api');
  const failure = new Error('unexpected');
  for (const listener of mockListeners) listener(failure);
  expect(mockCaptureError.mock.calls).toEqual([[failure, { componentName: 'SignIn' }]]);
});
