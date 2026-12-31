import { SyncRateLimitError } from '../error.js';
import { errorAnswer, type PostHandler } from './conformance-server.js';
import {
  assert,
  assertEqual,
  loseAnswer,
  loseRequest,
  REPEAT_FOR_MS,
  type ConformanceApp,
  scenario,
  type ConformanceWorld,
  type Scenario,
} from './conformance-world.js';
import { countUnsentRequests } from './list.js';

const RETRY_AFTER_SECONDS = 30;
const refuse: PostHandler = () => errorAnswer(422, 'text_too_long');
const busy: PostHandler = () =>
  errorAnswer(503, 'busy', { 'retry-after': String(RETRY_AFTER_SECONDS) });

const texts = (posts: readonly { readonly text: string }[]) => posts.map((post) => post.text);

async function addAll(app: ConformanceApp, notes: readonly [string, string][]): Promise<string[]> {
  const ids: string[] = [];
  for (const [text, lane] of notes) ids.push(await app.add(text, lane));
  return ids;
}

function inOneApp(work: (app: ConformanceApp, world: ConformanceWorld) => Promise<void>): Scenario {
  return (world) => world.inApp((app) => work(app, world));
}

export const laneCases: readonly [string, Scenario][] = [
  [
    'keeps the order of a lane after an error and goes on with another lane',
    inOneApp(async (app, world) => {
      const ids = await addAll(app, [
        ['a1', 'a'],
        ['a2', 'a'],
        ['a3', 'a'],
        ['b1', 'b'],
      ]);
      world.server.next(
        (commit) => commit(),
        () => errorAnswer(503, 'busy'),
      );
      assert((await app.run()) !== undefined, 'the run hides the 503');
      assertEqual(texts(world.server.posts), ['a1', 'a2', 'b1'], 'the first run');
      await app.run();
      const [a1, a2, a3, b1] = ids;
      assertEqual(world.server.effects, [a1, b1, a2, a3], 'the order of the effects');
    }),
  ],
  [
    'tells the scheduler how long the server asked to wait',
    inOneApp(async (app, world) => {
      await app.add('one');
      world.server.next(busy);
      const error = await app.run();
      assert(error instanceof SyncRateLimitError, 'the error has no time');
      const wait = Date.parse(error.retryAt) - Date.now();
      assert(wait > 0 && wait <= RETRY_AFTER_SECONDS * 1000, 'the time is wrong');
    }),
  ],
  [
    'ends the run for all lanes when the connection is lost, and starts with another lane next time',
    inOneApp(async (app, world) => {
      await addAll(app, [
        ['a1', 'a'],
        ['b1', 'b'],
      ]);
      world.server.next(loseRequest);
      await app.run();
      assertEqual(texts(world.server.posts), ['a1'], 'the first run');
      await app.run();
      assertEqual(texts(world.server.posts), ['a1', 'b1', 'a1'], 'both runs');
    }),
  ],
  [
    'keeps a refused request with its status and code until it is discarded',
    inOneApp(async (app, world) => {
      const [refused] = await addAll(app, [
        ['a1', 'a'],
        ['a2', 'a'],
      ]);
      world.server.next(refuse);
      assertEqual(await app.run(), undefined, 'the rejection of the run');
      await app.run();
      const [first] = app.requests();
      assert(first?.state === 'refused', 'the request is not refused');
      assertEqual([first.status, first.code], [422, 'text_too_long'], 'the refusal');
      assertEqual(world.server.posts.length, 1, 'the number of sent requests');
      assert(await app.queue.discard(refused ?? ''), 'the request stayed');
      await app.run();
      assertEqual(texts(world.server.posts), ['a1', 'a2'], 'what was sent');
    }),
  ],
  [
    'discards a refused request with the rest of its lane',
    inOneApp(async (app, world) => {
      const [refused] = await addAll(app, [
        ['a1', 'a'],
        ['b1', 'b'],
        ['a2', 'a'],
      ]);
      world.server.next(refuse, () => errorAnswer(503, 'busy'));
      await app.run();
      assert(await app.queue.discard(refused ?? '', { lane: true }), 'the lane stayed');
      const left = app.requests().map(({ lane }) => lane);
      assertEqual(left, ['b'], 'the lanes that are left');
    }),
  ],
  [
    'resolves a run that finds only requests of unknown outcome',
    inOneApp(async (app, world) => {
      await addAll(app, [
        ['a1', 'a'],
        ['b1', 'b'],
      ]);
      world.server.next(
        () => errorAnswer(503, 'busy'),
        () => errorAnswer(503, 'busy'),
      );
      await app.run();
      world.wait(REPEAT_FOR_MS);
      world.server.answer = 'unknown';
      for (const run of [1, 2]) {
        assertEqual(await app.run(), undefined, 'the rejection of the run');
        assertEqual(world.server.questions, 2 * run, 'the number of questions');
      }
      assertEqual(app.states(), ['unknown', 'unknown'], 'the list');
    }),
  ],
  scenario('keeps a damaged request, counts it and goes on with other lanes', async (world) => {
    const app = await world.openApp();
    const [damaged] = await addAll(app, [
      ['a1', 'a'],
      ['a2', 'a'],
      ['b1', 'b'],
    ]);
    await app.store.withTransaction(({ keyValues }) =>
      keyValues.set(`baukit.requests/entry/${damaged ?? ''}`, { format: 1, kind: 'note' }),
    );
    const next = await world.restart(app);
    assertEqual(await next.run(), undefined, 'the rejection of the run');
    assertEqual(texts(world.server.posts), ['b1'], 'what was sent');
    assertEqual(next.states(), ['unreadable', 'waiting'], 'the list');
    assertEqual(await countUnsentRequests(next.store), 2, 'the number of unsent requests');
    assert(await next.queue.discard(damaged ?? ''), 'the damaged request stayed');
    await next.run();
    assertEqual(next.states(), [], 'the list');
    await next.stop();
  }),
  scenario('keeps a request of a newer version until the app can read it', async (world) => {
    const newer = await world.openApp({ version: 2 });
    await newer.add('one');
    const older = await world.restart(newer);
    await older.run();
    assertEqual(older.states(), ['unreadable'], 'the list');
    assertEqual(world.server.posts.length, 0, 'the number of sent requests');
    const again = await world.restart(older, { version: 2 });
    await again.run();
    assertEqual(world.server.effects.length, 1, 'the number of effects');
    await again.stop();
  }),
  [
    'withdraws a request that never left',
    inOneApp(async (app, world) => {
      const id = await app.add('one');
      assertEqual(await app.queue.discard(id), false, 'the discard');
      assertEqual(await app.queue.withdraw(id), true, 'the withdrawal');
      await app.run();
      assertEqual(world.server.posts.length, 0, 'the number of sent requests');
    }),
  ],
  [
    'withdraws a request that never left with the rest of its lane',
    inOneApp(async (app, world) => {
      const [, second] = await addAll(app, [
        ['a1', 'a'],
        ['a2', 'a'],
        ['b1', 'b'],
        ['a3', 'a'],
      ]);
      assertEqual(await app.queue.withdraw(second ?? '', { lane: true }), true, 'the withdrawal');
      await app.run();
      assertEqual(texts(world.server.posts), ['a1', 'b1'], 'what was sent');
    }),
  ],
  [
    'withdraws nothing of a lane when the server can have its first request',
    inOneApp(async (app, world) => {
      const [first] = await addAll(app, [
        ['a1', 'a'],
        ['a2', 'a'],
      ]);
      world.server.next(loseAnswer);
      await app.run();
      assertEqual(await app.queue.withdraw(first ?? '', { lane: true }), false, 'the withdrawal');
      assertEqual(app.states(), ['uncertain', 'waiting'], 'the list');
    }),
  ],
  [
    'does not withdraw a request that the server can have',
    inOneApp(async (app, world) => {
      const id = await app.add('one');
      world.server.next(loseAnswer);
      await app.run();
      assertEqual(app.states(), ['uncertain'], 'the list');
      assertEqual(await app.queue.withdraw(id), false, 'the withdrawal');
      assertEqual(await app.queue.discard(id), false, 'the discard');
      await app.run();
      assertEqual(world.server.effects.length, 1, 'the number of effects');
    }),
  ],
  scenario('starts over after its list was damaged, and only then', async (world) => {
    const app = await world.openApp();
    await app.add('lost');
    assertEqual(await app.queue.startOver(), false, 'the start over of a readable list');
    assertEqual(app.states(), ['waiting'], 'the list');
    await app.store.withTransaction(({ keyValues }) =>
      keyValues.set('baukit.requests/index', { format: 2 }),
    );
    const newer = await world.restart(app);
    assertEqual(await newer.queue.startOver(), false, 'the start over of a newer list');
    assertEqual(newer.queue.getSnapshot().status, 'unreadable', 'the snapshot');
    await newer.store.withTransaction(({ keyValues }) =>
      keyValues.set('baukit.requests/index', { format: 1, entries: 'none' }),
    );
    assertEqual(await newer.queue.startOver(), true, 'the start over of a damaged list');
    assertEqual(newer.states(), [], 'the list');
    await newer.add('new');
    assertEqual(await newer.run(), undefined, 'the rejection of the run');
    assertEqual(texts(world.server.posts), ['new'], 'what was sent');
    await newer.stop();
  }),
];
