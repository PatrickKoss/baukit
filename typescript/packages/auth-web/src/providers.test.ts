import { beforeEach, describe, expect, expectTypeOf, it, vi } from 'vitest';
import { OidcError } from './index.js';
import { ClerkWebClient } from './clerk.js';
import { WorkOsWebClient } from './workos.js';

const mocks = vi.hoisted(() => ({
  getToken: vi.fn<() => Promise<string | null>>(),
  clerkLoad: vi.fn<() => Promise<void>>(),
  clerkSignIn: vi.fn<() => Promise<void>>(),
  clerkSignOut: vi.fn<() => Promise<void>>(),
  clerkNavigate: vi.fn<(to: string) => Promise<void>>(),
  clerkSessions: [] as {
    id: string;
    user: { id: string };
    getToken: () => Promise<string | null>;
  }[],
  getUser: vi.fn<() => { id: string } | undefined>(),
  getAccessToken: vi.fn<() => Promise<string>>(),
  workosSignIn: vi.fn<() => Promise<void>>(),
  workosSignOut: vi.fn<() => Promise<void>>(),
  refreshFailure: undefined as (() => void) | undefined,
  refreshed: undefined as ((response: { user: { id: string } }) => void) | undefined,
  clerkUser: undefined as { id: string } | null | undefined,
  clerkListener: undefined as
    ((state: { user: { id: string } | null | undefined }) => void) | undefined,
}));

/** What the SDK does when it learns that `user` is the one signed in. */
function clerkReports(user: { id: string } | null | undefined): void {
  mocks.clerkUser = user;
  mocks.clerkListener?.({ user });
}
interface WorkOsHooks {
  readonly onRefreshFailure: () => void;
  readonly onRefresh?: (response: { user: { id: string } }) => void;
}
vi.mock('@clerk/clerk-js', () => ({
  Clerk: class {
    get session() {
      return mocks.clerkUser === undefined
        ? undefined
        : mocks.clerkUser && { getToken: mocks.getToken };
    }
    get user() {
      return mocks.clerkUser;
    }
    addListener(listener: (state: { user: { id: string } | null | undefined }) => void) {
      mocks.clerkListener = listener;
      return () => undefined;
    }
    load = mocks.clerkLoad;
    loaded = true;
    redirectToSignIn = mocks.clerkSignIn;
    navigate = mocks.clerkNavigate;
    setActive = ({ session }: { session: string }) => {
      const listed = mocks.clerkSessions.find(({ id }) => id === session);
      if (listed === undefined) return Promise.reject(new Error(`No session ${session}`));
      clerkReports(listed.user);
      return Promise.resolve();
    };
    get client() {
      return { signedInSessions: mocks.clerkSessions };
    }
    /** Drops its own reference before it asks the server, as the SDK does. */
    async signOut(onEnded: () => void) {
      clerkReports(undefined);
      await mocks.clerkSignOut();
      onEnded();
      clerkReports(null);
    }
  },
}));
vi.mock('@workos-inc/authkit-js', () => ({
  createClient: vi.fn((_id: string, options: WorkOsHooks) => {
    mocks.refreshFailure = options.onRefreshFailure;
    mocks.refreshed = options.onRefresh;
    return Promise.resolve({
      getUser: mocks.getUser,
      getAccessToken: mocks.getAccessToken,
      signIn: mocks.workosSignIn,
      signOut: mocks.workosSignOut,
    });
  }),
  LoginRequiredError: class extends Error {},
  RefreshError: class extends Error {
    constructor(public readonly isTransient: boolean) {
      super('refresh');
    }
  },
}));
import { LoginRequiredError } from '@workos-inc/authkit-js';

beforeEach(() => {
  vi.clearAllMocks();
  mocks.getToken.mockResolvedValue('clerk-token');
  mocks.clerkListener = undefined;
  mocks.clerkUser = undefined;
  mocks.clerkLoad.mockImplementation(() => {
    clerkReports({ id: 'alice' });
    return Promise.resolve();
  });
  mocks.clerkSignIn.mockResolvedValue();
  mocks.clerkSignOut.mockResolvedValue();
  mocks.clerkNavigate.mockResolvedValue();
  mocks.clerkSessions = [];
  mocks.getUser.mockReturnValue({ id: 'user_123' });
  mocks.getAccessToken.mockResolvedValue('workos-token');
  mocks.workosSignIn.mockResolvedValue();
  mocks.workosSignOut.mockResolvedValue();
});

describe('Clerk browser contract', () => {
  it('loads once, forwards refresh and template, and uses hosted redirects', async () => {
    const client = new ClerkWebClient({
      publishableKey: 'pk_test',
      redirectUri: 'https://app.test',
      jwtTemplate: 'api',
    });
    expect(await client.handleCallback()).toBe(true);
    expect(await client.accessToken({ forceRefresh: true })).toBe('clerk-token');
    expect(mocks.getToken).toHaveBeenCalledWith({ skipCache: true, template: 'api' });
    await client.login();
    expect(mocks.clerkSignIn).toHaveBeenCalledWith({
      signInForceRedirectUrl: 'https://app.test',
      signUpForceRedirectUrl: 'https://app.test',
    });
    expect(await client.logout()).toBe(true);
    expect(mocks.clerkNavigate).toHaveBeenCalledWith('https://app.test');
    expect(client.hasSession()).toBe(false);
    expect(mocks.clerkLoad).toHaveBeenCalledTimes(1);
  });
  it('emits terminal expiry once and blocks SDK tokens after local clearing', async () => {
    const client = new ClerkWebClient({
      publishableKey: 'pk_test',
      redirectUri: 'https://app.test',
    });
    const expired = vi.fn();
    const unsubscribe = client.subscribeSessionExpired(expired);
    await client.handleCallback();
    mocks.getToken.mockResolvedValue(null);
    expect(await client.accessToken()).toBeUndefined();
    expect(expired).toHaveBeenCalledWith({ type: 'session-expired', reason: 'refresh_rejected' });
    mocks.getToken.mockResolvedValue('stale');
    expect(await client.accessToken()).toBeUndefined();
    expect(mocks.getToken).toHaveBeenCalledTimes(1);
    unsubscribe();
    await client.login();
    mocks.getToken.mockResolvedValue(null);
    await client.accessToken();
    expect(expired).toHaveBeenCalledTimes(1);
  });
});

describe('WorkOS browser contract', () => {
  it('uses AuthKit sign-in, callback, refresh and logout behind the contract', async () => {
    const client = new WorkOsWebClient({ clientId: 'client_app', redirectUri: 'https://app.test' });
    expect(await client.handleCallback()).toBe(true);
    await client.login();
    expect(mocks.workosSignIn).toHaveBeenCalledTimes(1);
    expect(await client.accessToken({ forceRefresh: true })).toBe('workos-token');
    expect(mocks.getAccessToken).toHaveBeenCalledWith({ forceRefresh: true });
    expect(await client.logout()).toBe(true);
    expect(mocks.workosSignOut).toHaveBeenCalledWith({
      returnTo: 'https://app.test',
      navigate: false,
    });
    expect(await client.accessToken()).toBeUndefined();
  });
  it('keeps the session on network failure and clears it on terminal rejection', async () => {
    const client = new WorkOsWebClient({ clientId: 'client_app', redirectUri: 'https://app.test' });
    const expired = vi.fn();
    client.subscribeSessionExpired(expired);
    await client.handleCallback();
    mocks.getAccessToken.mockRejectedValueOnce(new TypeError('network'));
    await expect(client.accessToken()).rejects.toMatchObject<Partial<OidcError>>({
      code: 'refresh_failed',
      retryable: true,
    });
    expect(client.hasSession()).toBe(true);
    expect(expired).not.toHaveBeenCalled();
    mocks.getAccessToken.mockRejectedValueOnce(new LoginRequiredError());
    expect(await client.accessToken()).toBeUndefined();
    expect(client.hasSession()).toBe(false);
    expect(expired).toHaveBeenCalledTimes(1);
  });
  it('observes background SDK refresh failure and supports unsubscribing', async () => {
    const client = new WorkOsWebClient({ clientId: 'client_app', redirectUri: 'https://app.test' });
    const expired = vi.fn();
    const unsubscribe = client.subscribeSessionExpired(expired);
    await client.handleCallback();
    mocks.refreshFailure?.();
    expect(client.hasSession()).toBe(false);
    expect(expired).toHaveBeenCalledTimes(1);
    unsubscribe();
    mocks.refreshFailure?.();
    expect(expired).toHaveBeenCalledTimes(1);
  });
});

describe.each([
  [
    'Clerk',
    () => new ClerkWebClient({ publishableKey: 'pk_test', redirectUri: 'https://app.test' }),
  ],
  [
    'WorkOS',
    () => new WorkOsWebClient({ clientId: 'client_app', redirectUri: 'https://app.test' }),
  ],
] as const)('%s local clearing', (_provider, create) => {
  it('emits nothing without a reason and blocks token access', async () => {
    const client = create();
    await client.handleCallback();
    const expired = vi.fn();
    client.subscribeSessionExpired(expired);
    client.clearSession();
    expect(client.hasSession()).toBe(false);
    expect(await client.accessToken()).toBeUndefined();
    expect(expired).not.toHaveBeenCalled();
  });

  it('ends the session of a caller without types that names nobody', async () => {
    const client = create();
    await client.handleCallback();
    const expired = vi.fn();
    client.subscribeSessionExpired(expired);

    const options = { reason: 'profile_erased' as const };
    expectTypeOf(options).not.toExtend<Parameters<typeof client.clearSession>[0]>();
    const untyped: { clearSession(options: object): void } = client;
    untyped.clearSession(options);

    expect(client.hasSession()).toBe(false);
    expect(expired).toHaveBeenCalledExactlyOnceWith({
      type: 'session-expired',
      reason: 'profile_erased',
    });
  });

  it('emits profile_erased once and isolates throwing listeners', async () => {
    const client = create();
    await client.handleCallback();
    const throwing = vi.fn(() => {
      throw new Error('observer');
    });
    const expired = vi.fn();
    client.subscribeSessionExpired(throwing);
    client.subscribeSessionExpired(expired);
    expect(() => {
      client.clearSession({ reason: 'profile_erased', erased: { profileId: 'profile' } });
    }).not.toThrow();
    expect(client.hasSession()).toBe(false);
    expect(await client.accessToken()).toBeUndefined();
    expect(throwing).toHaveBeenCalledTimes(1);
    expect(expired).toHaveBeenCalledTimes(1);
    expect(expired).toHaveBeenCalledWith({
      type: 'session-expired',
      reason: 'profile_erased',
      erased: { profileId: 'profile' },
    });
  });
});

describe('another account in the vendor session', () => {
  async function clerkAsAlice() {
    const client = new ClerkWebClient({
      publishableKey: 'pk_test',
      redirectUri: 'https://app.test',
    });
    const reasons: string[] = [];
    client.subscribeSessionExpired(({ reason }) => reasons.push(reason));
    await client.handleCallback();
    return { client, reasons };
  }

  it('is reported by Clerk in the tick in which its SDK changes the user', async () => {
    const { client, reasons } = await clerkAsAlice();
    clerkReports({ id: 'alice' });
    expect(reasons).toEqual([]);

    clerkReports(undefined);
    clerkReports({ id: 'bob' });

    expect(reasons).toEqual(['account_changed']);
    await expect(client.accessToken()).resolves.toBe('clerk-token');
  });

  it('is reported by Clerk as signed out when nobody follows', async () => {
    const { client, reasons } = await clerkAsAlice();

    clerkReports(null);

    expect(reasons).toEqual(['signed_out']);
    await expect(client.accessToken()).resolves.toBeUndefined();
  });

  it('is not reported by Clerk after the own sign-out', async () => {
    const { client, reasons } = await clerkAsAlice();
    await client.logout();
    clerkReports(null);
    expect(reasons).toEqual([]);
  });

  it.each(['clerk-token', null])(
    'gets nothing from a Clerk token call of the account before (%s)',
    async (token) => {
      const { client, reasons } = await clerkAsAlice();
      mocks.getToken.mockImplementationOnce(() => {
        clerkReports({ id: 'bob' });
        return Promise.resolve(token);
      });

      await expect(client.accessToken()).resolves.toBeUndefined();

      expect(client.hasSession()).toBe(true);
      expect(reasons).toEqual(['account_changed']);
    },
  );

  it('is reported by WorkOS when its refresh returns another user', async () => {
    const client = new WorkOsWebClient({ clientId: 'client_app', redirectUri: 'https://app.test' });
    const reasons: string[] = [];
    client.subscribeSessionExpired(({ reason }) => reasons.push(reason));
    await client.handleCallback();
    mocks.refreshed?.({ user: { id: 'user_123' } });
    expect(reasons).toEqual([]);
    mocks.getAccessToken.mockImplementationOnce(() => {
      mocks.getUser.mockReturnValue({ id: 'bob' });
      mocks.refreshed?.({ user: { id: 'bob' } });
      return Promise.resolve('bob-token');
    });

    await expect(client.accessToken()).resolves.toBeUndefined();

    expect(reasons).toEqual(['account_changed']);
    mocks.getAccessToken.mockResolvedValue('bob-token');
    await expect(client.accessToken()).resolves.toBe('bob-token');
  });
});

describe('a vendor sign-out that fails', () => {
  const clerk = () =>
    new ClerkWebClient({ publishableKey: 'pk_test', redirectUri: 'https://app.test' });

  async function signedInClerk() {
    const client = clerk();
    const reasons: string[] = [];
    client.subscribeSessionExpired(({ reason }) => reasons.push(reason));
    await client.handleCallback();
    return { client, reasons };
  }

  it.each([
    ['answers an error', () => mocks.clerkSignOut.mockRejectedValueOnce(new Error('503'))],
    ['is unreachable and the SDK hides it', () => undefined],
  ])('keeps the Clerk account when Clerk %s', async (_what, fail) => {
    const { client, reasons } = await signedInClerk();
    const onSignedOut = vi.fn();
    fail();
    mocks.clerkSessions = [{ id: 'session_1', user: { id: 'alice' }, getToken: mocks.getToken }];

    await expect(client.logout({ onSignedOut })).rejects.toMatchObject({
      code: 'logout_failed',
      retryable: true,
    });

    expect(onSignedOut).not.toHaveBeenCalled();
    expect(mocks.clerkNavigate).not.toHaveBeenCalled();
    expect(client.hasSession()).toBe(true);
    await expect(client.accessToken()).resolves.toBe('clerk-token');
    expect(reasons).toEqual([]);

    const reloaded = clerk();
    await expect(reloaded.handleCallback()).resolves.toBe(true);

    mocks.clerkSessions = [];
    await expect(client.logout({ onSignedOut })).resolves.toBe(true);
    expect(onSignedOut).toHaveBeenCalledOnce();
    expect(client.hasSession()).toBe(false);
  });

  it('forgets the kept Clerk session once Clerk reports nobody', async () => {
    const { client, reasons } = await signedInClerk();
    mocks.clerkSignOut.mockRejectedValueOnce(new Error('503'));
    await expect(client.logout()).rejects.toMatchObject({ code: 'logout_failed' });

    clerkReports(null);

    expect(client.hasSession()).toBe(false);
    expect(reasons).toEqual(['signed_out']);
  });

  it('keeps the WorkOS account when AuthKit cannot end the session', async () => {
    const client = new WorkOsWebClient({ clientId: 'client_app', redirectUri: 'https://app.test' });
    await client.handleCallback();
    mocks.workosSignOut.mockRejectedValueOnce(new Error('NoSessionError'));

    await expect(client.logout()).rejects.toMatchObject({ code: 'logout_failed' });

    expect(client.hasSession()).toBe(true);
    await expect(client.accessToken()).resolves.toBe('workos-token');
  });
});
