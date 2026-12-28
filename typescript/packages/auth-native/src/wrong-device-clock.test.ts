import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { ClerkNativeClient } from './clerk.js';
import { scheduleTokenRenewal, type OidcSession, type SecureStoragePort } from './index.js';
import { createWorkOsNativeClient } from './workos.js';

const SERVER_START = 1_798_451_096_000;
const SECOND = 1_000;
const HOUR = 3_600 * SECOND;
const DAY = 24 * HOUR;
const LIFETIME = 300 * SECOND;
const LEAD = 30 * SECOND;
const CLOCKS = [
  { clock: 'right', offset: 0 },
  { clock: '269 s ahead', offset: 269 * SECOND },
  { clock: '271 s ahead', offset: 271 * SECOND },
  { clock: '301 s ahead', offset: 301 * SECOND },
  { clock: '127 days ahead', offset: 127 * DAY },
  { clock: '10 minutes behind', offset: -600 * SECOND },
  { clock: '127 days behind', offset: -127 * DAY },
];

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

/** A server whose clock is right while the clock of the device is `offset` away from it. */
function tokenServer({ offset = 0, lifetime = LIFETIME, withIssuedAt = true }) {
  const startedAt = performance.now();
  vi.setSystemTime(SERVER_START + offset);
  const issued: number[] = [];
  const issue = (): string => {
    const sinceStart = performance.now() - startedAt;
    issued.push(sinceStart);
    const iat = Math.floor((SERVER_START + sinceStart) / SECOND);
    const claims = {
      iss: 'https://auth.example.test',
      sub: 'user_123',
      sid: 'session_123',
      ...(withIssuedAt ? { iat } : {}),
      exp: iat + lifetime / SECOND,
      jti: issued.length,
    };
    return `header.${btoa(JSON.stringify(claims))}.abcdefghijklmnopqrstuvwxyz`;
  };
  return { issue, issued };
}

function memoryStorage(values = new Map<string, string>()): SecureStoragePort {
  return {
    get: (key) => Promise.resolve(values.get(key) ?? null),
    set: (key, value) => Promise.resolve(void values.set(key, value)),
    delete: (key) => Promise.resolve(void values.delete(key)),
  };
}

interface RenewingClient {
  session(): OidcSession | undefined;
  subscribe(listener: (session: OidcSession | undefined) => void): () => void;
  accessToken(options: { readonly forceRefresh: boolean }): Promise<string | undefined>;
}

/** Plans the next renewal for each session, as an app does. */
function keepRenewed(client: RenewingClient): void {
  let cancel = (): void => undefined;
  const plan = (session: OidcSession | undefined): void => {
    cancel();
    if (session === undefined) return;
    cancel = scheduleTokenRenewal({
      issuedAt: session.issuedAt,
      expiresAt: session.expiresAt,
      renew: () => client.accessToken({ forceRefresh: true }),
      random: () => 1,
    });
  };
  client.subscribe(plan);
  plan(client.session());
}

async function clerkApp(issue: () => string): Promise<ClerkNativeClient> {
  const client = new ClerkNativeClient();
  client.bind({
    subject: () => 'user_123',
    getToken: () => Promise.resolve(issue()),
    signIn: () => Promise.resolve(true),
    signOut: () => Promise.resolve(),
  });
  await client.signIn();
  keepRenewed(client);
  return client;
}

async function workOsApp(issue: () => string) {
  const client = createWorkOsNativeClient(
    { issuer: 'https://api.workos.test', clientId: 'client', redirectUri: 'app://oauth' },
    {
      now: () => Date.now(),
      fetch: () => Promise.resolve(Response.json({ access_token: issue(), refresh_token: 'r' })),
      storage: memoryStorage(),
      browser: {
        authorize: () =>
          Promise.resolve({
            type: 'success',
            code: 'code',
            state: 'state',
            expectedState: 'state',
            codeVerifier: 'verifier',
          }),
        endSession: () => Promise.resolve(true),
      },
    },
  );
  await client.signIn();
  keepRenewed(client);
  return client;
}

describe.each([
  { provider: 'Clerk', open: clerkApp },
  { provider: 'WorkOS', open: workOsApp },
])('$provider on a device with a wrong clock', ({ open }) => {
  it.each(CLOCKS)('renews 30 s before the token ends when the clock is $clock', async (device) => {
    const { issue, issued } = tokenServer(device);

    await open(issue);
    await vi.advanceTimersByTimeAsync(2 * LIFETIME);

    expect(issued).toEqual([0, LIFETIME - LEAD, 2 * (LIFETIME - LEAD)]);
  });

  it.each([
    { jump: '1 h forward', by: HOUR },
    { jump: '1 h back', by: -HOUR },
    { jump: '127 days forward', by: 127 * DAY },
  ])('keeps the rhythm when the clock jumps $jump while the app is open', async ({ by }) => {
    const { issue, issued } = tokenServer({});
    await open(issue);
    await vi.advanceTimersByTimeAsync(60 * SECOND);

    vi.setSystemTime(Date.now() + by);
    await vi.advanceTimersByTimeAsync(2 * LIFETIME - 60 * SECOND);

    expect(issued).toEqual([0, LIFETIME - LEAD, 2 * (LIFETIME - LEAD)]);
  });

  it('renews a token of 10 s at most every 10 s', async () => {
    const { issue, issued } = tokenServer({ lifetime: 10 * SECOND });
    await open(issue);
    await vi.advanceTimersByTimeAsync(60 * SECOND);
    expect(issued).toEqual([0, 10, 20, 30, 40, 50, 60].map((seconds) => seconds * SECOND));
  });
});

it('renews a token without iat at most every 10 s when the clock is ahead', async () => {
  const { issue, issued } = tokenServer({ offset: 271 * SECOND, withIssuedAt: false });
  await clerkApp(issue);
  await vi.advanceTimersByTimeAsync(60 * SECOND);
  expect(issued.length).toBeGreaterThan(1);
  expect(issued.length).toBeLessThanOrEqual(7);
});

it('keeps the end of a token from the cache of the Clerk SDK when the clock is right', async () => {
  const { issue } = tokenServer({});
  const cached = issue();
  await vi.advanceTimersByTimeAsync(100 * SECOND);
  const client = new ClerkNativeClient();
  client.bind({
    subject: () => 'user_123',
    getToken: () => Promise.resolve(cached),
    signIn: () => Promise.resolve(true),
    signOut: () => Promise.resolve(),
  });
  await client.initialize();
  expect(client.session()?.expiresAt).toBe(SERVER_START + LIFETIME);
});

it.each(CLOCKS)(
  'asks Clerk again soon after a start without network when the clock is $clock',
  async ({ offset }) => {
    const { issue } = tokenServer({ offset });
    const storage = memoryStorage();
    const saved = { storage, storageKey: 'clerk.session' };
    const online = new ClerkNativeClient(saved);
    let answer = (): Promise<string> => Promise.resolve(issue());
    const port = {
      subject: () => 'user_123',
      getToken: () => answer(),
      signIn: () => Promise.resolve(true),
      signOut: () => Promise.resolve(),
    };
    online.bind(port);
    await online.initialize();
    await vi.advanceTimersByTimeAsync(0);

    answer = () => Promise.reject(new TypeError('Network request failed'));
    const restarted = new ClerkNativeClient(saved);
    restarted.bind(port);
    const start = restarted.initialize();
    await vi.advanceTimersByTimeAsync(5 * SECOND);
    await start;
    keepRenewed(restarted);
    const fresh = issue();
    answer = () => Promise.resolve(fresh);
    await vi.advanceTimersByTimeAsync(10 * SECOND);

    expect(restarted.session()?.accessToken).toBe(fresh);
  },
);
