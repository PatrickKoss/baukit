import { traceSinkFromEnv, TraceRun } from '@baukit/trace-validation';
import fc from 'fast-check';
import { afterEach, expect, it, vi } from 'vitest';

import type { RequestConformanceStore } from './requests/conformance-storage.js';
import type { ConformanceApp } from './requests/conformance-world.js';
import { SyncLocalApplyError, SyncTransportError } from './error.js';
import { dexieDevice } from './test-support/request-devices.js';
import type { TabName } from './test-support/request-trace.js';
import { TracedWorld, type Fate } from './test-support/traced-world.js';

const RUNS = 200;
const MAX_LAST_RUNS = 8;
const FINAL = ['refused', 'withdrawn', 'done'];

type Step =
  | { readonly type: 'run' | 'withdraw' | 'end-run' | 'crash'; readonly tab: TabName }
  | { readonly type: 'meet'; readonly fate: Fate; readonly pick: number }
  | { readonly type: 'days'; readonly days: number }
  | { readonly type: 'no-token' };

const tab = fc.constantFrom<TabName>('a', 'b');
const fate: fc.Arbitrary<Fate> = fc.record({
  at: fc.constantFrom('commit', 'refuse', 'lose'),
  answer: fc.constantFrom('arrives', 'breaks-off', 'gateway-error'),
});
const step: fc.Arbitrary<Step> = fc.oneof(
  { weight: 4, arbitrary: fc.record({ type: fc.constant('run'), tab }) },
  { weight: 4, arbitrary: fc.record({ type: fc.constant('meet'), fate, pick: fc.nat() }) },
  { weight: 2, arbitrary: fc.record({ type: fc.constantFrom('end-run', 'crash'), tab }) },
  { weight: 1, arbitrary: fc.record({ type: fc.constant('withdraw'), tab }) },
  {
    weight: 2,
    arbitrary: fc.record({ type: fc.constant('days'), days: fc.constantFrom(2, 8, 31) }),
  },
  { weight: 2, arbitrary: fc.constant({ type: 'no-token' }) },
);
const run = (name: TabName): Step => ({ type: 'run', tab: name });
const meets = (at: Fate['at'], answer: Fate['answer'], pick = 0): Step => ({
  type: 'meet',
  fate: { at, answer },
  pick,
});
const endRun: Step = { type: 'end-run', tab: 'a' };
const days = (count: number): Step => ({ type: 'days', days: count });

/** Runs that random steps reach too seldom. Each step ends before the next one starts. */
const STORIES: readonly (readonly Step[])[] = [
  [run('a'), meets('commit', 'breaks-off'), run('b'), meets('commit', 'arrives')],
  [run('a'), meets('commit', 'breaks-off'), days(2), run('b'), meets('commit', 'arrives')],
  [run('a'), meets('lose', 'breaks-off'), run('b'), meets('refuse', 'arrives')],
  [
    run('a'),
    endRun,
    run('b'),
    meets('refuse', 'arrives', 1),
    meets('lose', 'breaks-off'),
    run('a'),
  ],
  [run('a'), endRun, days(8), run('b'), meets('commit', 'arrives'), run('a')],
  [run('a'), meets('lose', 'breaks-off'), days(8), run('b'), meets('commit', 'arrives'), days(31)],
  [{ type: 'no-token' }, run('a'), { type: 'withdraw', tab: 'b' }],
  [run('a'), meets('refuse', 'arrives')],
];
const STORY_PAUSE = 200;

const pauses = fc.array(fc.nat({ max: 12 }), { minLength: 5, maxLength: 5 });

async function pause(turns: number): Promise<void> {
  for (let turn = 0; turn < turns; turn += 1) {
    await new Promise((resolve) => setImmediate(resolve));
  }
}

/** Two tabs over one stored request. A tab that crashes opens again with what is stored. */
class Tabs {
  private readonly stops: Record<TabName, AbortController[]> = { a: [], b: [] };
  private readonly running = new Set<Promise<unknown>>();

  private constructor(
    private readonly world: TracedWorld,
    private readonly store: RequestConformanceStore,
    private readonly apps: Record<TabName, ConformanceApp>,
  ) {}

  static async open(world: TracedWorld): Promise<Tabs> {
    const store = await world.openStore();
    const apps = { a: await world.openTab('a', store), b: await world.openTab('b', store) };
    return new Tabs(world, store, apps);
  }

  add(isSentAtOnce: boolean): Promise<unknown> {
    const { trace } = this.world;
    if (!isSentAtOnce) return trace.act('a', () => this.apps.a.add('text'));
    this.watch(trace.act('a', () => this.apps.a.addAndSend('text')));
    return vi.waitFor(() => {
      expect(trace.outcome).not.toBe('missing');
    });
  }

  run(name: TabName): void {
    const stop = new AbortController();
    this.stops[name].push(stop);
    this.watch(this.world.trace.act(name, () => this.apps[name].queue.run(stop.signal)));
  }

  endRuns(name: TabName): void {
    for (const stop of this.stops[name].splice(0)) stop.abort();
  }

  async crash(name: TabName): Promise<void> {
    const { storage, queue } = this.apps[name];
    storage.isDead = true;
    this.watch(queue.close());
    this.apps[name] = await this.world.openTab(name, this.store);
  }

  async withdraw(name: TabName): Promise<void> {
    const [request] = this.apps[name].requests();
    if (request === undefined) return;
    const { queue } = this.apps[name];
    await this.world.trace.act(name, () => queue.withdraw(request.id), true);
  }

  get isRunning(): boolean {
    return this.running.size > 0;
  }

  async close(): Promise<void> {
    for (const app of Object.values(this.apps)) await app.queue.close();
    await this.store.close();
  }

  private watch(work: Promise<unknown>): void {
    const ended = work.catch((error: unknown) => {
      if (error instanceof SyncTransportError || error instanceof SyncLocalApplyError) return;
      throw error;
    });
    this.running.add(ended);
    void ended.finally(() => this.running.delete(ended));
  }
}

function meet({ flights }: TracedWorld, pick: number, next: Fate): void {
  [...flights][pick % Math.max(flights.size, 1)]?.meet(next);
}

async function perform(world: TracedWorld, tabs: Tabs, next: Step): Promise<void> {
  switch (next.type) {
    case 'run':
      tabs.run(next.tab);
      return;
    case 'meet':
      meet(world, next.pick, next.fate);
      return;
    case 'end-run':
      tabs.endRuns(next.tab);
      return;
    case 'crash':
      return tabs.crash(next.tab);
    case 'withdraw':
      return tabs.withdraw(next.tab);
    case 'days':
      world.passDays(next.days);
      return;
    case 'no-token':
      world.isTokenMissing = true;
  }
}

/** Lets everything arrive until the request is over. */
async function settle(world: TracedWorld, tabs: Tabs): Promise<void> {
  world.isTokenMissing = false;
  for (let last = 0; last < MAX_LAST_RUNS; last += 1) {
    while (tabs.isRunning || world.flights.size > 0) {
      meet(world, 0, { at: 'commit', answer: 'arrives' });
      await pause(1);
    }
    if (FINAL.includes(world.trace.outcome)) break;
    tabs.run('a');
  }
  world.passDays(31);
}

afterEach(() => {
  vi.unstubAllGlobals();
});

it('does each request at most once, whatever happens to two tabs and their requests', async () => {
  const { locks } = globalThis.navigator;
  let count = 0;
  await fc.assert(
    fc.asyncProperty(
      fc.array(step, { minLength: 10, maxLength: 30, size: 'max' }),
      pauses,
      fc.boolean(),
      async (steps, lengths, isSentAtOnce) => {
        count += 1;
        const world = new TracedWorld(await dexieDevice(), `trace-${String(count)}`);
        const nextPause = (at: number) => pause(lengths[at % lengths.length] ?? 0);
        world.delayAnswer = () => nextPause(steps.length);
        vi.stubGlobal('navigator', { locks: world.trace.watchLocks(locks) });
        const tabs = await Tabs.open(world);
        await tabs.add(isSentAtOnce);
        for (const [at, next] of steps.entries()) {
          await perform(world, tabs, next);
          await nextPause(at);
        }
        await settle(world, tabs);
        await tabs.close();
        world.trace.write(traceSinkFromEnv(new TraceRun('request_queue', count)));
        expect(world.trace.outcome).toBeOneOf(FINAL);
        expect(world.server.effects).toHaveLength(world.trace.outcome === 'done' ? 1 : 0);
      },
    ),
    { numRuns: RUNS, examples: STORIES.map((story) => [[...story], [STORY_PAUSE], false]) },
  );
}, 60_000);
