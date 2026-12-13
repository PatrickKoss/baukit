import { createDeviceAppearance } from './device-appearance';
import { defaultAppearance } from './appearance';

const stored = new Map<string, string>();
jest.mock('expo-sqlite/localStorage/install', () => ({}));

beforeEach(() => {
  stored.clear();
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true,
    value: {
      getItem: (key: string) => stored.get(key) ?? null,
      setItem: (key: string, value: string) => {
        stored.set(key, value);
      },
    },
  });
});

it('reads what another start of the app wrote and stores no account data', () => {
  const telemetry = { captureError: jest.fn(() => Promise.resolve()) };
  const values = { mode: 'dark', primary: 'plum', secondary: 'green' } as const;
  const preferences = { ...values, analyticsConsent: 'granted', language: 'de' };
  createDeviceAppearance(telemetry).write(preferences);

  expect(createDeviceAppearance(telemetry).read()).toEqual(values);
  expect([...stored.values()].map((value): unknown => JSON.parse(value))).toEqual([values]);
});

it('starts with the product colors and reports a broken entry', () => {
  const telemetry = { captureError: jest.fn(() => Promise.resolve()) };
  createDeviceAppearance(telemetry).write(defaultAppearance);
  for (const key of stored.keys()) stored.set(key, '{');

  expect(createDeviceAppearance(telemetry).read()).toEqual(defaultAppearance);
  expect(telemetry.captureError).toHaveBeenCalledTimes(1);
});
