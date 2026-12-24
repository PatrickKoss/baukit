import { createApiRuntime, type FetchImplementation } from '@baukit/api-runtime';

import {
  createAccountSession,
  type AccountSession,
  type AccountSignInClient,
  type PushDeviceApi,
  type PushTokenStore,
} from '../account.js';
import type { SignOutResult } from '../native-oidc-types.js';

const UNAUTHORIZED = 401;

/** Lets every promise that does not wait for the test run to its end. */
export function settle(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

/** Work that stays open until the test finishes it. */
export interface Held {
  readonly pending: Promise<void>;
  readonly finish: () => void;
}

export function held(): Held {
  let finish: () => void = () => undefined;
  const pending = new Promise<void>((resolve) => {
    finish = resolve;
  });
  return { pending, finish };
}

export function accountOfToken(token: string | null | undefined): string {
  return token?.split('.')[0] ?? 'anonymous';
}

/** A sign-in client whose account changes when the test says so. */
export class FakeSignInClient implements AccountSignInClient {
  #session: { readonly subject: string; readonly accessToken: string } | undefined;
  #issued = 0;

  beforeToken = (): Promise<void> => Promise.resolve();

  readonly session = (): { readonly subject: string; readonly accessToken: string } | undefined =>
    this.#session;

  async accessToken(
    options: { readonly forceRefresh?: boolean } = {},
  ): Promise<string | undefined> {
    const asked = this.#session;
    if (asked === undefined) return undefined;
    await this.beforeToken();
    if (options.forceRefresh === true && this.#session === asked) this.switchTo(asked.subject);
    return this.#session?.accessToken;
  }

  signOut(): Promise<SignOutResult> {
    this.#session = undefined;
    return Promise.resolve({ providerLogout: 'completed' });
  }

  clearSession(): Promise<void> {
    this.#session = undefined;
    return Promise.resolve();
  }

  switchTo(subject: string): void {
    this.#issued += 1;
    this.#session = { subject, accessToken: `${subject}.${String(this.#issued)}` };
  }
}

interface HeldRequest {
  readonly arrived: Promise<void>;
  readonly answer: (response: Response) => void;
}

/** An API that knows every account by its token and logs `account METHOD path`. */
export class FakeAccountServer {
  readonly requests: string[] = [];
  readonly #held = new Map<string, { arrive: () => void; readonly response: Promise<Response> }>();

  /** Keeps the next such request open until the test answers it. */
  hold(line: string): HeldRequest {
    const arrival = held();
    let answer: HeldRequest['answer'] = () => undefined;
    const response = new Promise<Response>((resolve) => {
      answer = resolve;
    });
    this.#held.set(line, { arrive: arrival.finish, response });
    return { arrived: arrival.pending, answer };
  }

  readonly fetch: FetchImplementation = (input, init) => {
    const request = new Request(input, init);
    const account = accountOfToken(request.headers.get('authorization')?.replace('Bearer ', ''));
    const line = `${account} ${request.method} ${new URL(request.url).pathname}`;
    this.requests.push(line);
    const waiting = this.#held.get(line);
    if (waiting === undefined) return Promise.resolve(Response.json({ id: account }));
    this.#held.delete(line);
    waiting.arrive();
    return waiting.response;
  };
}

export function unauthorized(code: string): Response {
  return Response.json(
    { error: { code, message: code, requestId: 'request', details: {} } },
    { status: UNAUTHORIZED },
  );
}

/** The product's API as `account` calls it. */
export function apiOf(
  subject: string,
  account: AccountSession,
  server: FakeAccountServer,
): FetchImplementation {
  return createApiRuntime({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    fetch: server.fetch,
    retry: false,
    sessionSubject: () => subject,
    tokenProvider: async () => (await account.accessToken()) ?? null,
    onProfileErased: ({ subject, refusedAccount }) =>
      account.clearSession({
        reason: 'profile_erased',
        erased: { profileId: subject, account: refusedAccount },
      }),
    onUnauthorized: async () => {
      const token = await account.accessToken({ forceRefresh: true });
      return token === undefined ? 'handled' : 'retry-once';
    },
  }).fetch;
}

export interface SignedInAccount {
  readonly client: FakeSignInClient;
  readonly server: FakeAccountServer;
  readonly account: AccountSession;
  readonly api: FetchImplementation;
  readonly switchTo: (next: string) => AccountSession;
}

export function signedIn(subject: string): SignedInAccount {
  const client = new FakeSignInClient();
  const server = new FakeAccountServer();
  client.switchTo(subject);
  const account = createAccountSession(client, subject);
  const switchTo = (next: string): AccountSession => {
    client.switchTo(next);
    return createAccountSession(client, next);
  };
  return { client, server, account, api: apiOf(subject, account, server), switchTo };
}

/** Accounts that share one device. The server sends to the last one that registered the token. */
export class FakePushServer {
  owner: string | undefined;

  api(account: AccountSession, beforeRegister: () => Promise<void> = settled): PushDeviceApi {
    return {
      register: async () => {
        const caller = accountOfToken(await account.accessToken());
        await beforeRegister();
        this.owner = caller;
      },
      unregister: async () => {
        const caller = accountOfToken(await account.accessToken());
        if (this.owner === caller) this.owner = undefined;
      },
    };
  }
}

const settled = (): Promise<void> => Promise.resolve();

export interface MemoryTokens extends PushTokenStore {
  readonly value: () => string | null;
}

export function memoryTokens(initial: string | null = null): MemoryTokens {
  let stored = initial;
  return {
    value: () => stored,
    read: () => Promise.resolve(stored),
    write: (token: string) => {
      stored = token;
      return Promise.resolve();
    },
    clear: () => {
      stored = null;
      return Promise.resolve();
    },
  };
}
