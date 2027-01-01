import fc from 'fast-check';
import { expect, it } from 'vitest';

import { DAY_MS, errorAnswer, type PostHandler } from './requests/conformance-server.js';
import {
  ConformanceWorld,
  loseAnswer,
  loseRequest,
  type ConformanceApp,
} from './requests/conformance-world.js';
import { dexieDevice } from './test-support/request-devices.js';

const LANES = ['a', 'b'];
const MAX_STEPS = 25;
const MAX_CLOCK_ERROR_DAYS = 90;
const REFUSED = 422;

type Fault = (app: ConformanceApp) => PostHandler;

const crashAfterCommit: Fault = (app) => (commit) => {
  commit();
  return app.crash();
};
const crashAfterAnswer: Fault = (app) => (commit) => {
  app.storage.isDead = true;
  return commit();
};
const failDeletion: Fault = (app) => (commit) => {
  app.storage.failsDeletes = true;
  return commit();
};
const loseCommittedAnswer: Fault = () => (commit) => {
  commit();
  return errorAnswer(503, 'unavailable');
};
const faults: readonly Fault[] = [
  () => loseAnswer,
  () => loseRequest,
  (app) => () => app.crash(),
  crashAfterCommit,
  crashAfterAnswer,
  failDeletion,
  loseCommittedAnswer,
  () => () => errorAnswer(503, 'unavailable'),
  () => () => errorAnswer(409, 'idempotency_key_in_progress'),
  () => () => errorAnswer(REFUSED, 'refused'),
];

type Step =
  | { readonly type: 'add'; readonly lane: string }
  | { readonly type: 'run'; readonly faults: readonly Fault[] }
  | { readonly type: 'wait' | 'clock'; readonly days: number }
  | { readonly type: 'unsure'; readonly isUnsure: boolean };

const step: fc.Arbitrary<Step> = fc.oneof(
  fc.record({ type: fc.constant('add'), lane: fc.constantFrom(...LANES) }),
  fc.record({
    type: fc.constant('run'),
    faults: fc.array(fc.constantFrom(...faults), { maxLength: 3 }),
  }),
  fc.record({ type: fc.constant('wait'), days: fc.integer({ min: 0, max: 45 }) }),
  fc.record({
    type: fc.constant('clock'),
    days: fc.integer({ min: -MAX_CLOCK_ERROR_DAYS, max: MAX_CLOCK_ERROR_DAYS }),
  }),
  fc.record({ type: fc.constant('unsure'), isUnsure: fc.boolean() }),
);

interface Added {
  readonly id: string;
  readonly lane: string;
}

/**
 * The app runs until its clock changes. A clock that is set back while the app is closed for longer than the
 * setback looks normal to the queue, so the guide on offline requests promises nothing for that case.
 */
async function changeClock(world: ConformanceWorld, app: ConformanceApp, days: number) {
  world.isOffline = true;
  await app.run();
  world.clockError = days * DAY_MS;
  await app.run();
  world.isOffline = false;
}

async function perform(
  world: ConformanceWorld,
  app: ConformanceApp,
  next: Step,
  added: Added[],
): Promise<void> {
  switch (next.type) {
    case 'add':
      added.push({ lane: next.lane, id: await app.add('text', next.lane) });
      return;
    case 'wait':
      world.wait(next.days * DAY_MS);
      return;
    case 'unsure':
      world.server.answer = next.isUnsure ? 'unknown' : undefined;
      return;
    case 'clock':
      await changeClock(world, app, next.days);
      return;
    case 'run':
      world.server.replaceNext(next.faults.map((fault) => fault(app)));
      await app.run();
  }
}

/** Lets everything work until the list is empty. Resolves to the requests that the server refused. */
async function settle(app: ConformanceApp): Promise<ReadonlySet<string>> {
  const refused = new Set<string>();
  while (app.requests().length > 0) {
    expect(await app.run()).toBeUndefined();
    for (const { id, state } of app.requests()) {
      if (state !== 'refused') continue;
      refused.add(id);
      await app.queue.discard(id);
    }
  }
  return refused;
}

it.each([undefined, 'by-id' as const])(
  'has one effect for each request in the order of its lane, whatever happens (repeatable: %s)',
  async (repeatable) => {
    const options = repeatable === undefined ? {} : { repeatable };
    await fc.assert(
      fc.asyncProperty(fc.array(step, { maxLength: MAX_STEPS }), async (steps) => {
        const world = new ConformanceWorld(await dexieDevice());
        world.server.recognisesIds = repeatable === 'by-id';
        const added: Added[] = [];
        let app = await world.openApp(options);
        for (const next of steps) {
          await perform(world, app, next, added);
          if (app.storage.isDead || app.storage.failsDeletes) {
            app = await world.restart(app, options);
          }
        }
        world.server.replaceNext([]);
        world.server.answer = undefined;

        const refused = await settle(app);
        await app.stop();

        for (const lane of LANES) {
          const ids = added.filter((entry) => entry.lane === lane).map(({ id }) => id);
          const effects = world.server.effects.filter((id) => ids.includes(id));
          const mayHaveWorked = (id: string) => repeatable === 'by-id' && effects.includes(id);
          expect(effects).toEqual(ids.filter((id) => !refused.has(id) || mayHaveWorked(id)));
        }
      }),
      { numRuns: 150 },
    );
  },
  60_000,
);
