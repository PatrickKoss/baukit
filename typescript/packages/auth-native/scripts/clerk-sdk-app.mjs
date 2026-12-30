import { createRequire, registerHooks } from 'node:module';
import { dirname, join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { JSDOM } from 'jsdom';

const PUBLISHABLE_KEY = `pk_live_${Buffer.from('clerk.example.com$').toString('base64')}`;
export const DEVICE_TOKEN_KEY = '__clerk_client_jwt';

/** Runs the real SDK in its React Native build. Only the native modules are replaced. */
const NATIVE_MODULES = {
  'react-native': `
    exports.Platform = { OS: 'android', constants: {}, select: (options) => options.android };
    exports.NativeModules = {};
    exports.TurboModuleRegistry = { get: () => null };
    exports.AppState = { addEventListener: () => ({ remove() {} }) };
    exports.NativeEventEmitter = class { addListener() { return { remove() {} }; } };
    exports.Linking = {};
    exports.StyleSheet = { create: (styles) => styles };`,
  expo: `
    exports.requireNativeModule = () => { throw new Error('Cannot find native module'); };
    exports.requireOptionalNativeModule = () => null;
    exports.NativeModule = class {};
    exports.EventEmitter = class {};
    exports.requireNativeViewManager = () => null;
    exports.requireNativeView = () => null;`,
  'react-native-url-polyfill/auto': '',
  'react-native-url-polyfill/auto.js': '',
  'expo-auth-session': '',
  'expo-constants': 'exports.default = {};',
  'expo-crypto': '',
  'expo-secure-store': '',
  'expo-web-browser': '',
};

const require = createRequire(import.meta.url);
const clerkExpo = dirname(
  createRequire(require.resolve('@clerk/expo')).resolve('@clerk/expo/package.json'),
);

registerHooks({
  resolve(specifier, context, nextResolve) {
    if (Object.hasOwn(NATIVE_MODULES, specifier)) {
      return { url: `native:${specifier}`, format: 'commonjs', shortCircuit: true };
    }
    if (specifier === '@clerk/clerk-js') {
      const native = join(clerkExpo, '../clerk-js/dist/clerk.native.js');
      return { url: pathToFileURL(native).href, format: 'commonjs', shortCircuit: true };
    }
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (!url.startsWith('native:')) return nextLoad(url, context);
    return {
      format: 'commonjs',
      source: NATIVE_MODULES[url.slice('native:'.length)],
      shortCircuit: true,
    };
  },
});

export function memoryStorage() {
  const values = new Map();
  return {
    values,
    get: async (key) => values.get(key) ?? null,
    set: async (key, value) => {
      values.set(key, value);
    },
    delete: async (key) => {
      values.delete(key);
    },
  };
}

const encode = (value) => Buffer.from(JSON.stringify(value)).toString('base64url');

export function sessionToken() {
  const issuedAt = Math.floor(Date.now() / 1_000);
  const claims = {
    iss: 'https://clerk.example.com',
    sub: 'user_1',
    sid: 'sess_1',
    iat: issuedAt,
    exp: issuedAt + 60,
  };
  return `${encode({ alg: 'RS256' })}.${encode(claims)}.abcdefghijklmnopqrstuvwxyz`;
}

function clientResource(status = 'active') {
  const at = Date.now();
  const user = {
    object: 'user',
    id: 'user_1',
    email_addresses: [],
    phone_numbers: [],
    web3_wallets: [],
    external_accounts: [],
    enterprise_accounts: [],
    passkeys: [],
    organization_memberships: [],
    public_metadata: {},
    unsafe_metadata: {},
    created_at: at,
    updated_at: at,
  };
  const session = {
    object: 'session',
    id: 'sess_1',
    status,
    expire_at: at + 600_000,
    abandon_at: at + 600_000,
    last_active_at: at,
    last_active_token: { object: 'token', jwt: sessionToken() },
    user,
    public_user_data: { identifier: 'person', user_id: 'user_1' },
    created_at: at,
    updated_at: at,
  };
  return {
    object: 'client',
    id: 'client_1',
    sessions: [session],
    sign_in: null,
    sign_up: null,
    last_active_session_id: 'sess_1',
    created_at: at,
    updated_at: at,
  };
}

function json(body, status = 200) {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  });
}

const { DUMMY_CLERK_ENVIRONMENT_RESOURCE: environment } = require(
  join(clerkExpo, 'dist/cache/dummy-data/environment-resource.js'),
);

/** Clerk answers the request for the environment, and `client` answers the one for the client. */
function onlyEnvironment(client) {
  return (path) => (path.endsWith('/environment') ? json(environment) : client());
}

/** Clerk knows the device and its session. `activation` answers when the SDK activates the session. */
function signedIn({ status, activation } = {}) {
  return (path) => {
    if (path.endsWith('/environment')) return json(environment);
    if (path.includes('/tokens')) return json({ object: 'token', jwt: sessionToken() });
    const client = clientResource(status);
    if (!path.endsWith('/touch')) return json({ response: client });
    return activation?.() ?? json({ response: client.sessions[0], client });
  };
}

/** The answers of Clerk, or of what stands in front of it. */
const NETWORKS = {
  offline: () => {
    throw new TypeError('Network request failed');
  },
  /** The system also says that the device is offline, so the SDK loads with an empty client. */
  deviceOffline: () => NETWORKS.offline(),
  loginPage: () =>
    new Response('<html>Sign in</html>', { headers: { 'content-type': 'text/html' } }),
  blocked: () => new Response('<html>Blocked</html>', { status: 403 }),
  emptyAnswer: () => json({}),
  signedOut: () => json({ errors: [{ code: 'authentication_invalid', message: 'x' }] }, 401),
  clerk: signedIn(),
  pendingSession: signedIn({ status: 'pending' }),
  activationFails: signedIn({ activation: () => json({ errors: [] }, 503) }),
  activationRefused: signedIn({
    activation: () => json({ errors: [{ code: 'authentication_invalid', message: 'x' }] }, 401),
  }),
  clientNoContent: onlyEnvironment(() => new Response(null, { status: 204 })),
  clientHangs: onlyEnvironment(() => new Promise(() => undefined)),
  clientOffline: onlyEnvironment(() => NETWORKS.offline()),
  clientFails: onlyEnvironment(() => json({ errors: [] }, 503)),
  clientLoginPage: onlyEnvironment(() => NETWORKS.loginPage()),
  clientEmptyAnswer: onlyEnvironment(() => json({})),
  noClient: onlyEnvironment(() => json({ response: null, client: null })),
  noSession: onlyEnvironment(() =>
    json({ response: { ...clientResource(), sessions: [], last_active_session_id: null } }),
  ),
};

/** Starts an app with the built package and the real Clerk SDK. */
export async function startApp({ network, storage }) {
  const dom = new JSDOM('<div id="root"></div>', { url: 'http://localhost/' });
  const requests = [];
  let answer = NETWORKS[network];
  Object.assign(globalThis, {
    window: globalThis,
    document: dom.window.document,
    HTMLElement: dom.window.HTMLElement,
    HTMLIFrameElement: dom.window.HTMLIFrameElement,
    Node: dom.window.Node,
    addEventListener: () => undefined,
    removeEventListener: () => undefined,
    dispatchEvent: () => true,
    fetch: async (input) => {
      const path = new URL(input.url ?? input).pathname;
      requests.push(path);
      return answer(path);
    },
  });
  const device = {
    product: 'ReactNative',
    userAgent: 'node',
    get onLine() {
      return answer !== NETWORKS.deviceOffline;
    },
  };
  Object.defineProperty(globalThis, 'navigator', { value: device, configurable: true });
  const { createElement } = await import('react');
  const { createRoot } = await import('react-dom/client');
  const root = createRoot(dom.window.document.getElementById('root'));
  delete globalThis.document;
  delete device.userAgent;

  const { createClerkExpoClient } = await import('@baukit/auth-native/clerk-expo');
  const { client, Provider } = createClerkExpoClient(PUBLISHABLE_KEY, storage);
  const failures = [];
  client.subscribeFailure((failure) => failures.push(failure.name));
  root.render(createElement(Provider, {}));
  const { getClerkInstance } = await import('@clerk/expo');
  return {
    client,
    isSdkLoaded: () => getClerkInstance().loaded,
    requests,
    failures,
    changeNetwork: (next) => {
      answer = NETWORKS[next];
    },
  };
}

const POLL_MS = 50;

/** Counts its own waits and not the clock, so a machine without a free CPU gets more time. */
export async function until(condition, milliseconds) {
  for (let waited = 0; !condition(); waited += POLL_MS) {
    if (waited >= milliseconds)
      throw new Error(`Not reached after ${milliseconds} ms: ${condition}`);
    await delay(POLL_MS);
  }
}

/** The key under which the client keeps the session that it opens without network. */
export function savedSessionKey(storage) {
  return [...storage.values.keys()].find((key) => key.endsWith('.session'));
}
