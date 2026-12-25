const mockExtra: { apiBaseUrl?: string } = {};
jest.mock('expo-constants', () => ({ expoConfig: { extra: mockExtra } }));

const ORIGIN = 'https://app.example.test';
const DEVELOPMENT_API = 'http://localhost:{{ context.api_host_port }}';

function loadApiBaseUrl(build: {
  readonly os: 'android' | 'web';
  readonly development: boolean;
  readonly configured?: string;
}): string {
  Object.defineProperty(globalThis, '__DEV__', { configurable: true, value: build.development });
  if (build.configured !== undefined) mockExtra.apiBaseUrl = build.configured;
  let loaded = '';
  jest.isolateModules(() => {
    const native = jest.requireActual<typeof import('react-native')>('react-native');
    jest.replaceProperty(native.Platform, 'OS', build.os);
    loaded = jest.requireActual<typeof import('./api-base-url')>('./api-base-url').apiBaseUrl;
  });
  return loaded;
}

beforeEach(() => {
  delete mockExtra.apiBaseUrl;
  Object.defineProperty(window, 'location', { configurable: true, value: { origin: ORIGIN } });
});
afterAll(() => {
  Object.defineProperty(globalThis, '__DEV__', { configurable: true, value: true });
});

it.each(['web', 'android'] as const)('takes the configured API on %s', (os) => {
  const configured = 'https://api.example.test';
  expect(loadApiBaseUrl({ os, development: false, configured })).toBe(configured);
});

it.each(['web', 'android'] as const)('takes the local API in development on %s', (os) => {
  expect(loadApiBaseUrl({ os, development: true })).toBe(DEVELOPMENT_API);
});

it('has no API in a native production build without a configured one', () => {
  expect(loadApiBaseUrl({ os: 'android', development: false })).toBe('');
});
{% if context.pwa and not context.web %}
it.each([undefined, ''])('takes its own origin in a web export with the API %p', (configured) => {
  const build = { os: 'web', development: false } as const;
  expect(loadApiBaseUrl(configured === undefined ? build : { ...build, configured })).toBe(ORIGIN);
});
{% endif %}