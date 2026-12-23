import { PurchaseSession, type EntitlementBackend } from '@baukit/purchases-core';
import { traceSinkFromEnv, TraceRun, type TraceSink } from '@baukit/trace-validation';
import fc from 'fast-check';
import { describe, expect, it } from 'vitest';

import {
  AccountAnalytics,
  createAccountSession,
  PushRegistration,
  type AccountSession,
  type PushDeviceApi,
} from './account.js';
import {
  accountOfToken,
  FakeSignInClient,
  held,
  memoryTokens,
  settle,
  type Held,
} from './test-support/accounts.js';

const NOBODY = 'none';
const RUNS = 100;
const TIMEOUT_MS = 60_000;
const noRefresh = (): Promise<void> => Promise.resolve();
const services = ['store', 'push', 'analytics'] as const;
type Service = (typeof services)[number];

interface Login {
  readonly account: AccountSession;
  readonly backend: EntitlementBackend;
  readonly push: PushDeviceApi;
  readonly started: Set<Service>;
}

/**
 * Drives the real account session, push registration, analytics identity and purchase session over
 * services that answer when the test says so. Writes ClientAccountSwitch lines
 * (models/ClientAccountSwitch) when BAUKIT_TRACE_DIR is set.
 */
class Device {
  readonly users: Record<Service, string> = { store: NOBODY, push: NOBODY, analytics: NOBODY };
  readonly owners: Partial<Record<Service, Login | undefined>> = {};
  readonly foreignTokens: string[] = [];
  readonly #client = new FakeSignInClient();
  readonly #logins: Login[] = [];
  readonly #erased = new Set<string>();
  readonly #waiting: Held[] = [];
  readonly #running: Promise<unknown>[] = [];
  readonly #sink: TraceSink;

  readonly #store = new PurchaseSession({
    identify: async (subject) => {
      this.#called('store', 'set', subject);
      await this.#wait();
      this.#done('store', subject);
    },
    reset: async () => {
      this.#called('store', 'clear', NOBODY);
      await this.#wait();
      this.#done('store', NOBODY);
    },
    offerings: () => Promise.resolve({ current: null, all: {} }),
    purchase: () => Promise.resolve(),
    restore: () => Promise.resolve(),
    onCustomerUpdate: () => () => undefined,
  });
  readonly #push = new PushRegistration({
    source: { platform: 'android', currentToken: () => this.#wait().then(() => 'device-token') },
    tokens: memoryTokens(),
    installSecret: () => Promise.resolve('install-secret'),
  });
  readonly #analytics = new AccountAnalytics(() =>
    this.#wait().then(() => ({
      identify: (subject) => {
        this.#called('analytics', 'set', subject);
        this.#done('analytics', subject);
      },
      reset: () => {
        this.#called('analytics', 'clear', NOBODY);
        this.#done('analytics', NOBODY);
      },
    })),
  );

  constructor(sink: TraceSink) {
    this.#sink = sink;
  }

  currentLogin(): Login | undefined {
    return this.#client.session() === undefined ? undefined : this.#logins.at(-1);
  }

  signIn(subject: string): void {
    if (this.#erased.has(subject) || this.#client.session()?.subject === subject) return;
    this.#client.switchTo(subject);
    const account = createAccountSession(this.#client, subject);
    this.#logins.push({
      account,
      backend: { refreshEntitlement: () => this.#entitlement(account) },
      push: this.#pushApi(account),
      started: new Set(),
    });
    this.#emit('SignedIn', { subject });
  }

  /** The newest login is 0. An older one signs out late. */
  signOut(age: number): void {
    const account = this.#login(age)?.account;
    if (account !== undefined) this.#track(this.#end(account, () => account.signOut()));
  }

  start(service: Service): void {
    const login = this.currentLogin();
    if (login === undefined || login.started.has(service)) return;
    login.started.add(service);
    this.owners[service] = login;
    this.#emit('ServiceStart', { service, subject: login.account.subject });
    const starts = {
      store: () => this.#store.start(login.backend),
      push: () => this.#push.register(login.account, login.push),
      analytics: () => this.#analytics.identify(login.account),
    };
    this.#track(starts[service]());
  }

  end(service: Service, age: number): void {
    const login = this.#login(age);
    if (login?.started.has(service) !== true) return;
    if (this.owners[service] === login) this.owners[service] = undefined;
    this.#emit('ServiceEnd', { service, subject: login.account.subject });
    const ends = {
      store: () => this.#store.end(login.backend),
      push: () => this.#push.unregister(login.account, login.push),
      analytics: () => this.#analytics.reset(login.account),
    };
    this.#track(ends[service]());
  }

  deleteProfile(): void {
    const account = this.currentLogin()?.account;
    if (account !== undefined) this.#track(this.#deleteProfile(account));
  }

  finish(index: number): void {
    const [next] = this.#waiting.splice(index % Math.max(this.#waiting.length, 1), 1);
    next?.finish();
  }

  async finishAll(): Promise<void> {
    await settle();
    while (this.#waiting.length > 0) {
      this.finish(0);
      await settle();
    }
    await Promise.all(this.#running);
    this.#emit('Settled', {}, this.users);
    this.#sink.finish();
  }

  #login(age: number): Login | undefined {
    return this.#logins.at(-1 - age);
  }

  #wait(): Promise<void> {
    const wait = held();
    this.#waiting.push(wait);
    return wait.pending;
  }

  #track(operation: Promise<unknown>): void {
    this.#running.push(Promise.allSettled([operation]));
  }

  async #end(account: AccountSession, end: () => Promise<unknown>): Promise<void> {
    const before = this.#client.session();
    await end();
    if (before !== undefined && this.#client.session() === undefined) {
      this.#emit('SignedOut', { subject: account.subject });
    }
  }

  async #deleteProfile(account: AccountSession): Promise<void> {
    await this.#wait();
    const caller = await this.#callerOf(account, () => this.#wait());
    if (this.#erased.has(caller)) return;
    this.#erased.add(caller);
    this.#emit('ProfileDeleted', { subject: account.subject, token: caller });
    await this.#end(account, () =>
      account.clearSession({ reason: 'profile_erased', erased: { profileId: account.subject } }),
    );
  }

  async #entitlement(account: AccountSession) {
    await this.#wait();
    const suiteSubject = await this.#callerOf(account, () => this.#wait());
    await this.#wait();
    return {
      suiteSubject,
      tier: 'premium',
      features: [],
      revision: 1,
      mode: 'hub' as const,
      plansUrl: null,
      billing: null,
    };
  }

  #pushApi(account: AccountSession): PushDeviceApi {
    return {
      register: async () => {
        const caller = await this.#callerOf(account);
        this.#called('push', 'set', account.subject, caller);
        await this.#wait();
        this.#done('push', caller);
      },
      unregister: async () => {
        const caller = await this.#callerOf(account);
        this.#called('push', 'clear', NOBODY, caller);
        await this.#wait();
        this.#done('push', this.users.push === caller ? NOBODY : this.users.push);
      },
    };
  }

  /** `refresh` is the time the client needs for the token. */
  async #callerOf(account: AccountSession, refresh = noRefresh): Promise<string> {
    this.#client.beforeToken = refresh;
    const token = account.accessToken();
    this.#client.beforeToken = noRefresh;
    const caller = accountOfToken(await token);
    if (caller !== account.subject) this.foreignTokens.push(`${account.subject} sent ${caller}`);
    return caller;
  }

  #called(service: Service, op: 'set' | 'clear', user: string, token = NOBODY): void {
    this.#emit('ServiceCall', { service, op, user, token });
  }

  #done(service: Service, user: string): void {
    this.users[service] = user;
    this.#emit('ServiceDone', { service }, { user });
  }

  #emit(event: string, args: Record<string, string>, state: Record<string, string> = {}): void {
    this.#sink.emit({ model: 'ClientAccountSwitch', node: 'tab1', event, args, state });
  }
}

const subject = fc.constantFrom('account-a', 'account-b', 'account-c');
const service = fc.constantFrom(...services);
const age = fc.nat({ max: 1 });
type Step = (device: Device) => void;
const step = fc.oneof(
  {
    weight: 3,
    arbitrary: subject.map((next): Step => (device) => {
      device.signIn(next);
    }),
  },
  {
    weight: 1,
    arbitrary: age.map((login): Step => (device) => {
      device.signOut(login);
    }),
  },
  {
    weight: 6,
    arbitrary: service.map((name): Step => (device) => {
      device.start(name);
    }),
  },
  {
    weight: 3,
    arbitrary: fc.tuple(service, age).map(([name, login]): Step => (device) => {
      device.end(name, login);
    }),
  },
  {
    weight: 1,
    arbitrary: fc.constant<Step>((device) => {
      device.deleteProfile();
    }),
  },
  {
    weight: 8,
    arbitrary: fc.nat({ max: 7 }).map((index): Step => (device) => {
      device.finish(index);
    }),
  },
);

describe('the services of an account under interleavings', () => {
  it(
    'follow the account that started them last and only ever see its own token',
    async () => {
      let run = 0;
      await fc.assert(
        fc.asyncProperty(
          fc.array(step, { minLength: 15, maxLength: 40, size: 'max' }),
          async (steps) => {
            run += 1;
            const device = new Device(traceSinkFromEnv(new TraceRun('account_switch', run)));
            for (const apply of steps) {
              apply(device);
              await settle();
            }
            await device.finishAll();

            expect(device.foreignTokens).toEqual([]);
            for (const name of services) {
              const owner = device.owners[name];
              if (owner !== undefined && owner === device.currentLogin()) {
                expect([name, device.users[name]]).toEqual([name, owner.account.subject]);
              }
              if (owner === undefined && name !== 'push') {
                expect([name, device.users[name]]).toEqual([name, NOBODY]);
              }
            }
          },
        ),
        { numRuns: RUNS },
      );
    },
    TIMEOUT_MS,
  );
});
