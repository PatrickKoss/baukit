{% if context.auth_oidc %}import { OIDC_REDIRECT_PATH, PRODUCT_NAME } from './product';
import type { SignInClient } from './sign-in/port';

const mockStored = new Map<string, string>();
let mockLink: string | null = null;

jest.mock('expo-secure-store', () => ({
  WHEN_UNLOCKED_THIS_DEVICE_ONLY: 6,
  getItemAsync: (key: string) => Promise.resolve(mockStored.get(key) ?? null),
  setItemAsync: (key: string, value: string) => Promise.resolve(void mockStored.set(key, value)),
  deleteItemAsync: (key: string) => Promise.resolve(void mockStored.delete(key)),
}));
jest.mock('expo-linking', () => ({
  ...jest.requireActual<typeof import('expo-linking')>('expo-linking'),
  getLinkingURL: () => mockLink,
}));
jest.mock('expo-auth-session', () => ({
  makeRedirectUri: ({ scheme, path }: { scheme: string; path: string }) => `${scheme}://${path}`,
  ResponseType: { Code: 'code' },
  AuthRequest: class {
    public readonly state = 'state-of-the-page';
    public codeVerifier: string | undefined;
    public makeAuthUrlAsync(): Promise<string> {
      this.codeVerifier = 'verifier-of-the-page';
      return Promise.resolve('https://identity.example.test/authorize');
    }
    public promptAsync(): Promise<unknown> {
      return new Promise(() => undefined);
    }
  },
}));

const CALLBACK = `${PRODUCT_NAME}://${OIDC_REDIRECT_PATH}`;
const tokenRequests: string[] = [];

function answer(url: string, init?: RequestInit): Response {
  if (url.includes('/.well-known/')) {
    const issuer = url.replace('/.well-known/openid-configuration', '');
    return Response.json({
      issuer,
      authorization_endpoint: `${issuer}/authorize`,
      token_endpoint: `${issuer}/token`,
      userinfo_endpoint: `${issuer}/userinfo`,
    });
  }
  if (url.endsWith('/userinfo')) return Response.json({ sub: 'ada' });
  tokenRequests.push(String(init?.body));
  return Response.json({ access_token: 'token-of-ada', expires_in: 300 });
}

/** Starts the app with only the secure store left of an earlier process. */
function startProcess(): SignInClient {
  const native = jest.requireActual<typeof import('react-native')>('react-native');
  jest.replaceProperty(native.Platform, 'OS', 'android');
  let client: SignInClient | undefined;
  jest.isolateModules(() => {
    jest.doMock('react-native', () => native);
    client = jest.requireActual<typeof import('./auth')>('./auth').authClient;
  });
  if (client === undefined) throw new Error('The app has no sign-in client.');
  return client;
}

async function endAppWhileSigningIn(): Promise<void> {
  void startProcess().signIn();
  while (mockStored.size === 0) await new Promise((resolve) => setImmediate(resolve));
}

beforeEach(() => {
  mockStored.clear();
  mockLink = null;
  tokenRequests.length = 0;
  jest
    .spyOn(globalThis, 'fetch')
    .mockImplementation((input, init) => Promise.resolve(answer(input as string, init)));
});

afterEach(() => {
  jest.restoreAllMocks();
});

it('finishes the sign-in after Android ended the app while the page was open', async () => {
  await endAppWhileSigningIn();
  mockLink = `${CALLBACK}?code=the-code&state=state-of-the-page`;

  await expect(startProcess().initialize()).resolves.toMatchObject({ subject: 'ada' });
  expect(tokenRequests).toHaveLength(1);
  expect(tokenRequests[0]).toContain('code_verifier=verifier-of-the-page');
  expect([...mockStored.values()].join()).not.toContain('verifier-of-the-page');
});

it('stays signed out when another app opens the callback', async () => {
  await endAppWhileSigningIn();
  mockLink = `${CALLBACK}?code=foreign&state=foreign`;

  await expect(startProcess().initialize()).resolves.toBeUndefined();
  expect(tokenRequests).toHaveLength(0);
});
{% endif -%}
