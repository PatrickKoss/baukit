import { IDEMPOTENCY_KEY_EXPIRED_CODE } from '@baukit/api-runtime/idempotency';

import { errorAnswer } from './conformance-server.js';
import {
  ACCOUNT_B,
  assert,
  assertEqual,
  loseAnswer,
  loseRequest,
  openTwo,
  rejection,
  scenario,
  signal,
  type ConformanceWorld,
  type Scenario,
} from './conformance-world.js';

const texts = ({ server }: ConformanceWorld) => server.posts.map(({ text }) => text);

const unclear: Record<string, (world: ConformanceWorld) => void> = {
  'without a connection': (world) => {
    world.isOffline = true;
  },
  'for another account': (world) => {
    world.session = ACCOUNT_B;
  },
  'after a lost request': ({ server }) => {
    server.next(loseRequest);
  },
  'after a lost answer': ({ server }) => {
    server.next(loseAnswer);
  },
  ...Object.fromEntries(
    [401, 408, 429, 503].map((status) => [
      `after a ${String(status)}`,
      ({ server }: ConformanceWorld) => {
        server.next(() => errorAnswer(status, 'later'));
      },
    ]),
  ),
};

const keptCases = Object.entries(unclear).map(([when, spoil]) =>
  scenario(`keeps a request that it tried once ${when}`, async (world) => {
    const app = await world.openApp();
    spoil(world);
    const outcome = await app.addAndSend('one');
    assertEqual(outcome, { name: 'kept', id: app.requests()[0]?.id }, 'the outcome');
    assert(world.server.posts.length <= 1, 'the request was sent twice');
    await app.stop();
  }),
);

export const outcomeCases: readonly [string, Scenario][] = [
  ...keptCases,
  scenario('tells who adds a request the result of the server', async (world) => {
    const app = await world.openApp();
    const outcome = await app.addAndSend('one');
    const [id] = world.server.effects;
    assertEqual(outcome, { name: 'sent', id, result: { id } }, 'the outcome');
    assertEqual(app.sent, [id], 'the onSent calls');
    assertEqual(app.states(), [], 'the list');
    await app.stop();
  }),
  scenario('tells who adds a request the error of a refusal', async (world) => {
    const app = await world.openApp();
    world.server.next(() => errorAnswer(422, 'text_too_long'));
    const outcome = await app.addAndSend('one');
    assert(outcome.name === 'refused', `the outcome is ${outcome.name}`);
    assertEqual((outcome.error as { code?: unknown }).code, 'text_too_long', 'the code');
    assertEqual(app.states(), ['refused'], 'the list');
    await app.stop();
  }),
  scenario('tries a request once, also when the server refuses its key', async (world) => {
    const app = await world.openApp();
    world.server.next(() => errorAnswer(409, IDEMPOTENCY_KEY_EXPIRED_CODE));
    assertEqual((await app.addAndSend('one')).name, 'kept', 'the outcome');
    assertEqual(world.server.posts.length, 1, 'the number of sent requests');
    assertEqual(app.states(), ['waiting'], 'the list');
    await app.run();
    assertEqual(world.server.effects.length, 1, 'the number of effects');
    await app.stop();
  }),
  scenario('rejects a request that it could not store, and sends nothing', async (world) => {
    const app = await world.openApp();
    app.storage.isFull = true;
    const error = await rejection(app.addAndSend('one'));
    assertEqual((error as { code?: unknown }).code, 'storage_quota_exceeded', 'the code');
    assertEqual(world.server.posts.length, 0, 'the number of sent requests');
    await app.stop();
  }),
  scenario('sends what is ahead in the lane first and leaves other lanes', async (world) => {
    const app = await world.openApp();
    await app.add('a1', 'a');
    await app.add('b1', 'b');
    await app.add('a2', 'a');
    const outcome = await app.addAndSend('a3', { lane: 'a' });
    assertEqual(outcome.name, 'sent', 'the outcome');
    assertEqual(texts(world), ['a1', 'a2', 'a3'], 'what was sent');
    assertEqual(app.states(), ['waiting'], 'the list');
    await app.stop();
  }),
  scenario('keeps a request behind one that holds its lane', async (world) => {
    const app = await world.openApp();
    world.server.next(() => errorAnswer(422, 'refused'));
    await app.addAndSend('one');
    assertEqual((await app.addAndSend('two')).name, 'kept', 'the outcome');
    assertEqual(texts(world), ['one'], 'what was sent');
    assertEqual(app.states(), ['refused', 'waiting'], 'the list');
    await app.stop();
  }),
  scenario('stops waiting when the signal aborts, and the send goes on', async (world) => {
    const app = await world.openApp();
    const [sending, answering] = [signal(), signal()];
    world.server.next(async (commit) => {
      sending.reach();
      await answering.reached;
      return commit();
    });
    const caller = new AbortController();
    const outcome = app.addAndSend('one', { signal: caller.signal });
    await sending.reached;
    caller.abort();
    assertEqual((await outcome).name, 'kept', 'the outcome');
    answering.reach();
    await app.run();
    assertEqual(texts(world), ['one'], 'what was sent');
    assertEqual(app.sent.length, 1, 'the number of onSent calls');
    assertEqual(app.states(), [], 'the list');
    await app.stop();
  }),
  scenario('tells the outcome of a request that an active run takes', async (world) => {
    const app = await world.openApp();
    const [sending, answering] = [signal(), signal()];
    world.server.next(async (commit) => {
      sending.reach();
      await answering.reached;
      return commit();
    });
    await app.add('one');
    const run = app.run();
    await sending.reached;
    const stored = signal();
    const stop = app.queue.subscribe(() => {
      if (app.requests().length > 1) stored.reach();
    });
    const outcome = app.addAndSend('two');
    await stored.reached;
    stop();
    answering.reach();
    const { id, ...rest } = await outcome;
    assertEqual(rest, { name: 'sent', result: { id } }, 'the outcome');
    await run;
    assertEqual(texts(world), ['one', 'two'], 'what was sent');
    await app.stop();
  }),
  scenario('does not send again what another queue takes', async (world) => {
    const [first, second] = await openTwo(world);
    const [sending, answering] = [signal(), signal()];
    world.server.next(async (commit) => {
      sending.reach();
      await answering.reached;
      return commit();
    });
    await first.add('one');
    const run = first.run();
    await sending.reached;
    const seen = signal();
    const stop = first.queue.subscribe(() => {
      if (first.requests().length > 1) seen.reach();
    });
    const outcome = second.addAndSend('two');
    await seen.reached;
    stop();
    answering.reach();
    await run;
    const { name, ...rest } = await outcome;
    assert(name === 'kept' || !('result' in rest) || rest.result === undefined, 'a result');
    assert(name !== 'refused', 'the outcome is a refusal');
    assertEqual(texts(world), ['one', 'two'], 'what was sent');
    assertEqual(first.sent.length, 2, 'the number of onSent calls');
    await second.queue.close();
    await first.stop();
  }),
];
