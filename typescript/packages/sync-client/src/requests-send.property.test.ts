import fc from 'fast-check';
import { expect, it } from 'vitest';

import { errorAnswer, type PostHandler } from './requests/conformance-server.js';
import { ConformanceApp, ConformanceWorld } from './requests/conformance-world.js';
import type { RequestOutcome } from './requests.js';
import { dexieDevice } from './test-support/request-devices.js';

const REFUSED_TEXT = 'refused';

interface Start {
  readonly queue: 0 | 1;
  readonly work: 'run' | 'send' | 'send-refused';
  readonly pause: number;
}

const start: fc.Arbitrary<Start> = fc.record({
  queue: fc.constantFrom(0, 1),
  work: fc.constantFrom('run', 'send', 'send', 'send-refused'),
  pause: fc.nat({ max: 12 }),
});

const turnOfLoop = () => new Promise((resolve) => setTimeout(resolve, 0));

async function pause(turns: number): Promise<void> {
  for (let turn = 0; turn < turns; turn += 1) await turnOfLoop();
}

function slowServer(pauses: readonly number[]): PostHandler[] {
  return pauses.map((turns) => async (commit, { text }) => {
    await pause(turns);
    return text === REFUSED_TEXT ? errorAnswer(422, REFUSED_TEXT) : commit();
  });
}

interface Sent {
  readonly queue: number;
  readonly isRefused: boolean;
  readonly outcome: RequestOutcome;
}

/** Starts everything without waiting for it, so that requests arrive at each moment of a run. */
async function perform(world: ConformanceWorld, starts: readonly Start[]) {
  const first = await world.openApp();
  const apps = [first, new ConformanceApp(world, first.store, {})] as const;
  await apps[1].ready();
  const sending: Promise<Sent>[] = [];
  const runs: Promise<unknown>[] = [];
  for (const [at, { queue, work, pause: turns }] of starts.entries()) {
    const app = apps[queue];
    if (work === 'run') runs.push(app.run());
    else {
      const isRefused = work === 'send-refused';
      const text = isRefused ? REFUSED_TEXT : 'fine';
      const lane = isRefused ? String(at) : 'shared';
      sending.push(
        app.addAndSend(text, { lane }).then((outcome) => ({ queue, isRefused, outcome })),
      );
    }
    await pause(turns);
  }
  const sent = await Promise.all(sending);
  expect(await Promise.all(runs)).toEqual(runs.map(() => undefined));
  const onSent = apps.map((app) => app.sent);
  await apps[1].queue.close();
  await first.stop();
  return { sent, onSent };
}

it('sends each request once and loses no outcome, whenever it arrives during a run', async () => {
  await fc.assert(
    fc.asyncProperty(
      fc.array(start, { minLength: 1, maxLength: 8 }),
      fc.array(fc.nat({ max: 4 }), { minLength: 8, maxLength: 8 }),
      async (starts, pauses) => {
        const world = new ConformanceWorld(await dexieDevice());
        world.server.next(...slowServer(pauses));

        const { sent, onSent } = await perform(world, starts);

        const ids = sent.map(({ outcome }) => outcome.id).sort();
        expect(world.server.posts.map(({ id }) => id).sort()).toEqual(ids);
        for (const { queue, isRefused, outcome } of sent) {
          const { id } = outcome;
          const isTakenByOther = isRefused ? undefined : onSent[1 - queue]?.includes(id);
          if (isTakenByOther === true) {
            expect(outcome).toBeOneOf([
              { name: 'sent', id, result: undefined },
              { name: 'kept', id },
            ]);
          } else if (isRefused) {
            const isOneQueue = starts.every((other) => other.queue === queue);
            if (isOneQueue) expect(outcome.name).toBe('refused');
            else expect(outcome.name).toBeOneOf(['refused', 'kept']);
          } else {
            expect(outcome).toEqual({ name: 'sent', id, result: { id } });
          }
        }
      },
    ),
    { numRuns: 150 },
  );
}, 60_000);
