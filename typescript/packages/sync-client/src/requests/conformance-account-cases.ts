import type { ExpectedAccount } from '@baukit/api-runtime';
import {
  InMemoryScopedPersistenceRegistryStore,
  ScopedPersistenceLifecycle,
  type ClosableScopedPersistence,
} from '@baukit/data-contracts';

import { DAY_MS, errorAnswer } from './conformance-server.js';
import {
  ACCOUNT_A,
  ACCOUNT_B,
  assert,
  assertEqual,
  ConformanceApp,
  scenario,
  type ConformanceWorld,
  rejection,
  type Scenario,
} from './conformance-world.js';
import { countUnsentRequests } from './list.js';

interface OpenApp extends ClosableScopedPersistence {
  readonly app: ConformanceApp;
}

const ACCOUNTS = [ACCOUNT_A, ACCOUNT_B];

/** One run of the app with sign-in. The registry outlives it. */
class SignedInApp {
  /** Every partition that this run opened. */
  readonly partitions: string[] = [];
  private readonly lifecycle: ScopedPersistenceLifecycle<OpenApp>;

  constructor(
    private readonly world: ConformanceWorld,
    registry: InMemoryScopedPersistenceRegistryStore,
    erase = (storeName: string) => world.device.erase(storeName),
  ) {
    this.lifecycle = new ScopedPersistenceLifecycle<OpenApp>({
      namespace: 'conformance',
      registry,
      open: async ({ storeName, subject }) => {
        this.partitions.push(storeName);
        const account = ACCOUNTS.find((one) => one.subject === subject) ?? ACCOUNT_A;
        const app = new ConformanceApp(world, await world.device.open(storeName), {
          account,
          partition: storeName,
        });
        await app.ready();
        return { app, close: () => app.stop() };
      },
      erase: ({ storeName }) => erase(storeName),
      countUnsentChanges: async ({ storeName }) => {
        const store = await world.device.open(storeName);
        try {
          return await countUnsentRequests(store);
        } finally {
          await store.close();
        }
      },
      resetUserScopedState: () => undefined,
      now: () => world.server.now,
    });
  }

  async signIn(account: ExpectedAccount): Promise<ConformanceApp> {
    const partition = await this.lifecycle.selectSubject(account.subject);
    assert(partition !== undefined, 'the partition did not open');
    this.world.session = account;
    return partition.persistence.app;
  }

  /** An erased profile gets no partition again. */
  async refusesToOpen(account: ExpectedAccount): Promise<boolean> {
    return (await this.lifecycle.selectSubject(account.subject)) === undefined;
  }

  async signOut(): Promise<void> {
    this.world.session = undefined;
    await this.lifecycle.clear();
  }

  eraseProfile(account: ExpectedAccount): Promise<void> {
    return this.lifecycle.handleProfileErased(account.subject);
  }

  async purge(): Promise<readonly string[]> {
    const { deleted } = await this.lifecycle.purgeSignedOutPartitions({ unusedForMs: DAY_MS });
    return deleted.map(({ subject }) => subject);
  }
}

async function countLeft(world: ConformanceWorld, partitions: readonly string[]): Promise<number> {
  let left = 0;
  for (const partition of partitions) {
    const store = await world.device.open(partition);
    left += await countUnsentRequests(store);
    await store.close();
  }
  return left;
}

const newRegistry = () => new InMemoryScopedPersistenceRegistryStore();

function tokenSubjects(world: ConformanceWorld): string[] {
  return world.server.posts.map((post) => post.tokenSubject);
}

export const accountCases: readonly [string, Scenario][] = [
  scenario('keeps the requests of an account that signs out until it comes back', async (world) => {
    const device = new SignedInApp(world, newRegistry());
    const first = await device.signIn(ACCOUNT_A);
    await first.add('one');
    await first.add('two');
    await device.signOut();
    const other = await device.signIn(ACCOUNT_B);
    assertEqual(other.states(), [], 'the list of the other account');
    await other.run();
    assertEqual(world.server.posts.length, 0, 'the number of sent requests');
    await device.signOut();
    const back = await device.signIn(ACCOUNT_A);
    await back.run();
    assertEqual(world.server.effects.length, 2, 'the number of effects');
    assertEqual(tokenSubjects(world), ['login-a', 'login-a'], 'the senders');
    await device.signOut();
  }),
  scenario('sends nothing for another account after a change during a send', async (world) => {
    const app = await world.openApp();
    await app.add('one');
    await app.add('two', 'another lane');
    world.server.next((commit) => {
      world.session = ACCOUNT_B;
      return commit();
    });
    assert((await app.run()) !== undefined, 'the run hides the change');
    await app.run();
    assertEqual(tokenSubjects(world), ['login-a'], 'the senders');
    world.session = ACCOUNT_A;
    await app.run();
    assertEqual(world.server.effects.length, 2, 'the number of effects');
    assertEqual(app.states(), [], 'the list');
    await app.stop();
  }),
  scenario(
    'sends nothing with the token of another account that the session does not know yet',
    async (world) => {
      const app = await world.openApp();
      const id = await app.add('one');
      world.session = { ...ACCOUNT_A, tokenSubject: ACCOUNT_B.tokenSubject };
      assert((await app.run()) !== undefined, 'the run hides the change');
      assertEqual(world.server.posts.length, 0, 'the number of sent requests');
      assertEqual(await app.queue.withdraw(id), true, 'the withdrawal');
      await app.stop();
    },
  ),
  scenario('deletes all requests with the profile', async (world) => {
    const device = new SignedInApp(world, newRegistry());
    const app = await device.signIn(ACCOUNT_A);
    await app.add('one');
    await device.eraseProfile(ACCOUNT_A);
    assertEqual(await countLeft(world, device.partitions), 0, 'the number of requests left');
  }),
  scenario(
    'deletes all requests of an erased profile after a stop before the local deletion',
    async (world) => {
      const registry = newRegistry();
      const device = new SignedInApp(world, registry, () =>
        Promise.reject(new Error('The process ended.')),
      );
      const app = await device.signIn(ACCOUNT_A);
      await app.add('one');
      await rejection(device.eraseProfile(ACCOUNT_A));
      assertEqual(await countLeft(world, device.partitions), 1, 'the number before the restart');
      const next = new SignedInApp(world, registry);
      assert(await next.refusesToOpen(ACCOUNT_A), 'the erased profile opened again');
      assertEqual(await countLeft(world, device.partitions), 0, 'the number of requests left');
      assertEqual(world.server.posts.length, 0, 'the number of sent requests');
    },
  ),
  scenario('keeps a signed-out partition that holds only a refused request', async (world) => {
    const device = new SignedInApp(world, newRegistry());
    const app = await device.signIn(ACCOUNT_A);
    const id = await app.add('one');
    world.server.next(() => errorAnswer(422, 'text_too_long'));
    await app.run();
    await device.signOut();
    world.wait(2 * DAY_MS);
    assertEqual(await device.purge(), [], 'the deleted partitions');
    const back = await device.signIn(ACCOUNT_A);
    assertEqual(back.states(), ['refused'], 'the list');
    await back.queue.discard(id);
    await device.signOut();
    world.wait(2 * DAY_MS);
    assertEqual(await device.purge(), [ACCOUNT_A.subject], 'the deleted partitions');
  }),
];
