import { errorAnswer, DAY_MS, type PostHandler } from './conformance-server.js';
import {
  assert,
  assertEqual,
  loseAnswer,
  loseRequest,
  rejection,
  REPEAT_FOR_MS,
  type ConformanceApp,
  scenario,
  type ConformanceWorld,
  type Scenario,
} from './conformance-world.js';

const SIXTY_DAYS_MS = 60 * DAY_MS;

/** Sends one request whose first run goes wrong, starts the app again and returns it before its next run. */
async function afterBadRun(
  world: ConformanceWorld,
  spoil: (app: ConformanceApp) => void,
): Promise<ConformanceApp> {
  const app = await world.openApp();
  await app.add('one');
  spoil(app);
  await app.run();
  return world.restart(app);
}

async function assertDoneOnce(world: ConformanceWorld, app: ConformanceApp): Promise<void> {
  await app.run();
  assertEqual(world.server.effects.length, 1, 'the number of effects');
  assertEqual(app.states(), [], 'the list');
  await app.stop();
}

const crashes: Record<string, (world: ConformanceWorld, app: ConformanceApp) => void> = {
  'before the request leaves': (_world, app) => {
    app.storage.isDead = true;
  },
  'before the server commits': (world, app) => {
    world.server.next(() => app.crash());
  },
  'after the server commits': (world, app) => {
    world.server.next((commit) => {
      commit();
      return app.crash();
    });
  },
  'after the answer': (world, app) => {
    world.server.next((commit) => {
      app.storage.isDead = true;
      return commit();
    });
  },
  'while the request is removed': (_world, app) => {
    app.storage.failsDeletes = true;
  },
};

const crashCases = Object.entries(crashes).map(([moment, crash]): [string, Scenario] => [
  `has one effect after a crash ${moment}`,
  async (world) => {
    const app = await afterBadRun(world, (first) => {
      crash(world, first);
    });
    await assertDoneOnce(world, app);
  },
]);

const conflict: PostHandler = () => errorAnswer(409, 'version_conflict');

/** An unclear first attempt, then `after`, then a run in a restarted app. */
async function repeatAfter(
  world: ConformanceWorld,
  first: PostHandler,
  after: () => void,
): Promise<ConformanceApp> {
  const app = await afterBadRun(world, () => {
    world.server.next(first);
  });
  after();
  await app.run();
  return app;
}

const byId = { repeatable: 'by-id' } as const;

/** A lost first attempt of a request that the server recognises by its ID, in an app that starts again. */
async function byIdAfter(world: ConformanceWorld, first: PostHandler): Promise<ConformanceApp> {
  world.server.recognisesIds = true;
  const app = await world.openApp(byId);
  await app.add('one');
  world.server.next(first);
  await app.run();
  return world.restart(app, byId);
}

const byIdCases: readonly [string, Scenario][] = [
  scenario(
    'sends a late repeat of a request that the server recognises with a new key',
    async (world) => {
      const app = await byIdAfter(world, loseAnswer);
      world.wait(SIXTY_DAYS_MS);
      await app.run();
      const [first, second] = world.server.posts;
      assert(second !== undefined && first?.key !== second.key, 'the old key was sent again');
      await assertDoneOnce(world, app);
    },
  ),
  scenario(
    'repeats a request that the server recognises after the clock was set back',
    async (world) => {
      const app = await byIdAfter(world, loseAnswer);
      world.wait(SIXTY_DAYS_MS);
      world.clockError = -2 * SIXTY_DAYS_MS;
      await assertDoneOnce(world, app);
    },
  ),
  scenario(
    'keeps a request with a new key uncertain, because its first attempt can have worked',
    async (world) => {
      const app = await byIdAfter(world, loseAnswer);
      world.wait(2 * DAY_MS);
      world.server.recognisesIds = false;
      const answers: PostHandler[] = [(commit) => commit(), loseRequest];
      world.server.next(...answers);
      await app.run();
      const [, old, renewed] = world.server.posts;
      assert(renewed !== undefined && old?.key !== renewed.key, 'the request has no new key');
      const [request] = app.requests();
      assertEqual(request?.state, 'uncertain', 'the state');
      assertEqual(await app.queue.withdraw(request?.id ?? ''), false, 'the withdrawal');
      world.server.recognisesIds = true;
      const next = await world.restart(app, byId);
      await next.run();
      assertEqual(world.server.posts.at(-1)?.key, renewed.key, 'the key after a restart');
      await assertDoneOnce(world, next);
    },
  ),
  scenario(
    'refuses a request that the server recognises after a 4xx, without a question',
    async (world) => {
      const app = await byIdAfter(world, loseRequest);
      world.server.next(conflict);
      await app.run();
      assertEqual(app.states(), ['refused'], 'the list');
      assertEqual(world.server.questions, 0, 'the number of questions');
      await app.stop();
    },
  ),
];

const askCases: readonly [string, Scenario][] = [
  scenario(
    'sends with a new key when the answer comes after a restart and no effect is there',
    async (world) => {
      const app = await repeatAfter(world, loseRequest, () => {
        world.wait(REPEAT_FOR_MS);
        world.server.answer = 'unknown';
      });
      const next = await world.restart(app);
      const [request] = next.requests();
      const cause = request?.state === 'unknown' && request.cause;
      assertEqual(cause, { reason: 'too-late' }, 'the cause');
      world.server.answer = undefined;
      await assertDoneOnce(world, next);
    },
  ),
  scenario('tells isApplied the age of the last attempt, not of the first', async (world) => {
    const app = await repeatAfter(world, loseAnswer, () => {
      world.wait(DAY_MS / 2);
      world.server.next(loseAnswer);
      world.server.answer = 'unknown';
    });
    world.wait(REPEAT_FOR_MS);
    await app.run();
    world.wait(DAY_MS);
    await app.run();
    const next = await world.restart(app);
    world.clockError = -2 * REPEAT_FOR_MS;
    await next.run();
    assertEqual(app.ages, [REPEAT_FOR_MS, REPEAT_FOR_MS + DAY_MS], 'the ages');
    assertEqual(next.ages, [undefined], 'the age after the clock was set back');
    await next.stop();
  }),
];

export const deliveryCases: readonly [string, Scenario][] = [
  ...crashCases,
  ...byIdCases,
  ...askCases,
  scenario('repeats a lost answer with the same key', async (world) => {
    const app = await repeatAfter(world, loseAnswer, () => undefined);
    const [first, second] = world.server.posts;
    assert(first !== undefined && first.key === second?.key, 'the repeat has another key');
    assertEqual(world.server.questions, 0, 'the number of questions');
    await assertDoneOnce(world, app);
  }),
  scenario('does not send a late repeat when the effect is there', async (world) => {
    const app = await repeatAfter(world, loseAnswer, () => {
      world.wait(SIXTY_DAYS_MS);
    });
    assertEqual(world.server.posts.length, 1, 'the number of sent requests');
    assertEqual(app.sent.length, 1, 'the number of onSent calls');
    await assertDoneOnce(world, app);
  }),
  scenario('sends a late repeat with a new key when the effect is not there', async (world) => {
    const app = await repeatAfter(world, loseRequest, () => {
      world.wait(REPEAT_FOR_MS);
    });
    const [first, second] = world.server.posts;
    assert(second !== undefined && first?.key !== second.key, 'the old key was sent again');
    assertEqual(first?.id, second.id, 'the ID');
    await assertDoneOnce(world, app);
  }),
  scenario('keeps a late repeat while nobody knows about its effect', async (world) => {
    const app = await repeatAfter(world, loseAnswer, () => {
      world.wait(SIXTY_DAYS_MS);
      world.server.answer = 'unknown';
    });
    assertEqual(app.states(), ['unknown'], 'the list');
    const [request] = app.requests();
    assertEqual(await app.queue.withdraw(request?.id ?? ''), false, 'the withdrawal');
    assertEqual(world.server.posts.length, 1, 'the number of sent requests');
    world.server.answer = undefined;
    await assertDoneOnce(world, app);
  }),
  scenario('asks after the server says that the key expired', async (world) => {
    const app = await repeatAfter(world, loseAnswer, () => {
      world.wait(2 * DAY_MS);
    });
    assertEqual(world.server.questions, 1, 'the number of questions');
    await assertDoneOnce(world, app);
  }),
  scenario('sends a request that never left after 60 days with its key', async (world) => {
    world.isOffline = true;
    let app = await world.openApp();
    await app.add('one');
    await app.run();
    world.wait(SIXTY_DAYS_MS);
    app = await world.restart(app);
    assertEqual(app.states(), ['waiting'], 'the list');
    world.isOffline = false;
    await app.run();
    assertEqual(world.server.questions, 0, 'the number of questions');
    await assertDoneOnce(world, app);
  }),
  scenario('asks after a 409 that follows an unclear attempt', async (world) => {
    const app = await repeatAfter(world, loseAnswer, () => {
      world.server.next(conflict);
    });
    assertEqual(app.states(), [], 'the list');
    await assertDoneOnce(world, app);
  }),
  scenario('refuses after a 409 when the unclear attempt had no effect', async (world) => {
    const app = await repeatAfter(world, loseRequest, () => {
      world.server.next(conflict);
    });
    assertEqual(app.states(), ['refused'], 'the list');
    await app.run();
    assertEqual(world.server.posts.length, 2, 'the number of sent requests');
    assertEqual(world.server.effects.length, 0, 'the number of effects');
    await app.stop();
  }),
  scenario(
    'keeps the refusal while nobody knows about the unclear attempt before it',
    async (world) => {
      const app = await repeatAfter(world, loseRequest, () => {
        world.server.answer = 'unknown';
        world.server.next(conflict);
      });
      assertEqual(app.states(), ['unknown'], 'the list');
      const cause = { reason: 'refused', status: 409, code: 'version_conflict' };
      const next = await world.restart(app);
      const [unknown] = next.requests();
      assertEqual(unknown?.state === 'unknown' && unknown.cause, cause, 'the cause');
      world.server.answer = undefined;
      await next.run();
      const [request] = next.requests();
      assertEqual(request?.state === 'refused' && request.status, 409, 'the refusal');
      assertEqual(world.server.effects.length, 0, 'the number of effects');
      await next.stop();
    },
  ),
  scenario('has one effect when the clock was set back', async (world) => {
    const app = await repeatAfter(world, loseAnswer, () => {
      world.wait(SIXTY_DAYS_MS);
      world.clockError = -2 * SIXTY_DAYS_MS;
    });
    assertEqual(world.server.posts.length, 1, 'the number of sent requests');
    await assertDoneOnce(world, app);
  }),
  scenario('has one effect when an offline device notices the changed clock', async (world) => {
    const app = await repeatAfter(world, loseAnswer, () => {
      world.isOffline = true;
      world.clockError = -DAY_MS;
    });
    world.wait(SIXTY_DAYS_MS);
    world.clockError = -SIXTY_DAYS_MS;
    world.isOffline = false;
    await app.run();
    assertEqual(world.server.posts.length, 1, 'the number of sent requests');
    await assertDoneOnce(world, app);
  }),
  scenario('has one effect when the clock was set forward', async (world) => {
    const app = await repeatAfter(world, loseAnswer, () => {
      world.clockError = SIXTY_DAYS_MS;
    });
    await assertDoneOnce(world, app);
  }),
  scenario('rejects a new request on a full storage and changes nothing', async (world) => {
    const app = await world.openApp();
    await app.add('one');
    const before = app.queue.getSnapshot();
    app.storage.isFull = true;
    const error = await rejection(app.add('two'));
    assertEqual((error as { code?: unknown }).code, 'storage_quota_exceeded', 'the code');
    app.storage.isFull = false;
    assert(app.queue.getSnapshot() === before, 'the list changed');
    await assertDoneOnce(world, await world.restart(app));
  }),
];
