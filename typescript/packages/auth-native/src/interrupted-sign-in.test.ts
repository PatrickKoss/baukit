import { describe, expect, it } from 'vitest';

import {
  NativeOidcClient,
  type AuthorizationResult,
  type BrowserFlowPort,
  type SecureStoragePort,
} from './index.js';

const ISSUER = 'https://identity.example.test';
const REDIRECT_URI = 'product://oauth';
const STATE = 'state-of-the-page';
const VERIFIER = 'verifier-of-the-page';
const MINUTE_MS = 60_000;
const ANSWER = `${REDIRECT_URI}?code=the-code&state=${STATE}`;

/** The device outlives the processes of the app. */
class Device implements SecureStoragePort {
  public readonly stored = new Map<string, string>();
  public link: string | null = null;
  public now = 1_000_000;
  public tokenStatus = 200;
  public isOffline = false;
  public failingDelete: string | undefined;
  public failingSet: string | undefined;
  public readonly tokenRequests: URLSearchParams[] = [];
  public beforeSubject: (() => Promise<void>) | undefined;

  public readonly get = (key: string) => Promise.resolve(this.stored.get(key) ?? null);

  public readonly set = (key: string, value: string) => {
    if (this.failingSet !== undefined && key.endsWith(this.failingSet)) {
      return Promise.reject(new Error('locked'));
    }
    this.stored.set(key, value);
    return Promise.resolve();
  };

  public readonly delete = (key: string) => {
    if (this.failingDelete !== undefined && key.endsWith(this.failingDelete)) {
      return Promise.reject(new Error('locked'));
    }
    this.stored.delete(key);
    return Promise.resolve();
  };

  public startProcess(browser: BrowserFlowPort = pageThat(() => new Promise(() => undefined))) {
    return new NativeOidcClient(
      { issuer: ISSUER, clientId: 'app', redirectUri: REDIRECT_URI, storageKeyPrefix: 'app' },
      {
        storage: this,
        browser,
        startLink: () => this.link,
        now: () => this.now,
        fetch: (url, init) => this.answer(url, init),
      },
    );
  }

  public secrets(): string {
    return [...this.stored.values()].join(' ');
  }

  private async answer(url: string, init?: RequestInit): Promise<Response> {
    if (this.isOffline) throw new TypeError('offline');
    if (url.endsWith('/openid-configuration')) {
      return Response.json({
        issuer: ISSUER,
        authorization_endpoint: `${ISSUER}/authorize`,
        token_endpoint: `${ISSUER}/token`,
        userinfo_endpoint: `${ISSUER}/userinfo`,
      });
    }
    if (url.endsWith('/userinfo')) {
      await this.beforeSubject?.();
      return Response.json({ sub: 'ada' });
    }
    this.tokenRequests.push(init?.body as URLSearchParams);
    return Response.json(
      { access_token: 'token-of-ada', expires_in: 300 },
      { status: this.tokenStatus },
    );
  }
}

function pageThat(answers: () => Promise<AuthorizationResult>): BrowserFlowPort {
  return {
    authorize: async ({ beforeOpen }) => {
      await beforeOpen?.({ state: STATE, codeVerifier: VERIFIER });
      return answers();
    },
    endSession: () => Promise.resolve(true),
  };
}

function answered(state: string): AuthorizationResult {
  return { type: 'success', code: 'c', state, expectedState: STATE, codeVerifier: VERIFIER };
}

/** The person signs in, and Android ends the app while the page is open. */
async function deviceWithOpenPage(): Promise<Device> {
  const device = new Device();
  const client = device.startProcess();
  void client.signIn();
  await expect.poll(() => device.secrets()).toContain(VERIFIER);
  return device;
}

describe('a sign-in whose process ended while the page was open', () => {
  it('ends in the next process with the verifier of the first one', async () => {
    const device = await deviceWithOpenPage();
    device.link = ANSWER;

    const client = device.startProcess();

    await expect(client.initialize()).resolves.toMatchObject({ subject: 'ada' });
    expect(Object.fromEntries(device.tokenRequests[0] ?? [])).toMatchObject({
      grant_type: 'authorization_code',
      code: 'the-code',
      code_verifier: VERIFIER,
      redirect_uri: REDIRECT_URI,
    });
    expect(device.secrets()).not.toContain(VERIFIER);
    await expect(device.startProcess().initialize()).resolves.toMatchObject({ subject: 'ada' });
  });

  it('uses an answer once, also when Android reports the link again after the sign-out', async () => {
    const device = await deviceWithOpenPage();
    device.link = ANSWER;
    const client = device.startProcess();
    await client.initialize();
    await client.signOut();

    await expect(device.startProcess().initialize()).resolves.toBeUndefined();
    expect(device.tokenRequests).toHaveLength(1);
  });

  it.each([
    ['another state', `${REDIRECT_URI}?code=foreign&state=foreign`],
    ['no state', `${REDIRECT_URI}?code=foreign`],
    ['another address', `product://profile?code=foreign&state=${STATE}`],
  ])('refuses a link with %s and still takes the real answer', async (_name, link) => {
    const device = await deviceWithOpenPage();
    device.link = link;
    await expect(device.startProcess().initialize()).resolves.toBeUndefined();
    expect(device.tokenRequests).toHaveLength(0);

    device.link = ANSWER;
    await expect(device.startProcess().initialize()).resolves.toMatchObject({ subject: 'ada' });
  });

  it('ignores an answer when no sign-in is open', async () => {
    const device = new Device();
    device.link = ANSWER;
    await expect(device.startProcess().initialize()).resolves.toBeUndefined();
    expect(device.tokenRequests).toHaveLength(0);
  });

  it.each([
    ['is too late', 11 * MINUTE_MS],
    ['comes after the clock was set back', -MINUTE_MS],
  ])('fails when the answer %s, and leaves nothing behind', async (_name, passed) => {
    const device = await deviceWithOpenPage();
    device.now += passed;
    device.link = ANSWER;
    const client = device.startProcess();

    await expect(client.initialize()).rejects.toMatchObject({ code: 'authorization_failed' });
    expect(device.tokenRequests).toHaveLength(0);
    expect(device.stored.size).toBe(0);
    await expect(client.initialize()).resolves.toBeUndefined();
  });

  it('drops an old entry at a start without an answer', async () => {
    const device = await deviceWithOpenPage();
    await device.startProcess().initialize();
    expect(device.secrets()).toContain(VERIFIER);
    device.now += 11 * MINUTE_MS;
    await device.startProcess().initialize();
    expect(device.stored.size).toBe(0);
  });

  it.each(['{', '{}', JSON.stringify({ state: STATE, codeVerifier: '', startedAt: 1_000_000 })])(
    'drops the damaged entry %s',
    async (entry) => {
      const device = new Device();
      device.stored.set('app.pending-sign-in', entry);
      device.link = ANSWER;
      await expect(device.startProcess().initialize()).resolves.toBeUndefined();
      expect(device.stored.size).toBe(0);
    },
  );

  it('tells why the provider refused', async () => {
    const device = await deviceWithOpenPage();
    device.link = `${REDIRECT_URI}?error=access_denied&state=${STATE}`;
    const refused = device.startProcess().initialize();
    await expect(refused).rejects.toMatchObject({ code: 'authorization_failed' });
    await expect(refused).rejects.toHaveProperty('reason');
    expect(device.stored.size).toBe(0);
  });

  it.each([
    ['refuses the code', { tokenStatus: 400 }, 'token_exchange_failed'],
    ['cannot be reached', { isOffline: true }, 'discovery_failed'],
  ])('fails once when the provider %s', async (_name, state, code) => {
    const device = Object.assign(await deviceWithOpenPage(), state);
    device.link = ANSWER;
    const client = device.startProcess();
    await expect(client.initialize()).rejects.toMatchObject({ code });
    expect(device.stored.size).toBe(0);
    await expect(client.initialize()).resolves.toBeUndefined();
  });

  it('sends nothing when the device cannot delete the entry', async () => {
    const device = await deviceWithOpenPage();
    device.link = ANSWER;
    device.failingDelete = 'pending-sign-in';
    await expect(device.startProcess().initialize()).rejects.toMatchObject({
      code: 'storage_failed',
    });
    expect(device.tokenRequests).toHaveLength(0);
  });

  it('keeps the account that is signed in', async () => {
    const device = await deviceWithOpenPage();
    device.stored.set(
      'app.session',
      JSON.stringify({ subject: 'bob', accessToken: 'b', issuedAt: 0, expiresAt: 9_000_000 }),
    );
    device.link = ANSWER;
    await expect(device.startProcess().initialize()).resolves.toMatchObject({ subject: 'bob' });
    expect(device.tokenRequests).toHaveLength(0);
    expect(device.secrets()).not.toContain(VERIFIER);
  });

  it('signs nobody in when the app clears the session meanwhile', async () => {
    const device = await deviceWithOpenPage();
    device.link = ANSWER;
    const client = device.startProcess();
    device.beforeSubject = () => client.clearSession();
    await expect(client.initialize()).resolves.toBeUndefined();
    expect(device.stored.size).toBe(0);
  });
});

describe('a sign-in in one process', () => {
  it.each<[string, AuthorizationResult]>([
    ['success', answered(STATE)],
    ['a cancel', { type: 'cancel' }],
    ['a dismiss', { type: 'dismiss' }],
    ['a refusal', { type: 'error', reason: 'other' }],
    ['a foreign state', answered('foreign')],
  ])('leaves no verifier after %s', async (_name, answer) => {
    const device = new Device();
    const client = device.startProcess(pageThat(() => Promise.resolve(answer)));
    await client.signIn().catch(() => undefined);
    expect(device.secrets()).not.toContain(VERIFIER);
  });

  it('leaves no verifier when the page cannot open or the session is cleared', async () => {
    const device = new Device();
    const broken = device.startProcess(pageThat(() => Promise.reject(new Error('no browser'))));
    await expect(broken.signIn()).rejects.toMatchObject({ code: 'authorization_failed' });
    expect(device.stored.size).toBe(0);

    const cleared = await deviceWithOpenPage();
    await cleared.startProcess().clearSession();
    expect(cleared.stored.size).toBe(0);
  });

  it('works when the device cannot store the verifier', async () => {
    const device = new Device();
    device.failingSet = 'pending-sign-in';
    const client = device.startProcess(pageThat(() => Promise.resolve(answered(STATE))));
    await expect(client.signIn()).resolves.toEqual({ status: 'success', subject: 'ada' });
  });
});
