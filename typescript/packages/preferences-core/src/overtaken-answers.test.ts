import fc from 'fast-check';
import { describe, expect, it } from 'vitest';

import { createPreferenceController, type PreferenceRegistry } from './index.js';
import type { PreferenceStore } from './store.js';

interface TestPreferences {
  readonly theme: number;
  readonly language: number;
  readonly layout: number;
}

type Key = keyof TestPreferences;

const KEYS: readonly Key[] = ['theme', 'language', 'layout'];
const INITIAL: TestPreferences = { theme: 1, language: 1, layout: 1 };
const MAX_STEPS = 20;
const RUNS = 300;
const SETTLE_TICKS = 20;

const definitions: PreferenceRegistry<TestPreferences> = {
  theme: { key: 'theme', defaultValue: 0, normalize: Number, scope: 'synced' },
  language: { key: 'language', defaultValue: 0, normalize: Number, scope: 'synced' },
  layout: { key: 'layout', defaultValue: 0, normalize: Number, scope: 'synced' },
};

interface Request {
  readonly patch: Partial<TestPreferences>;
  readonly fails: boolean;
  readonly answer: (values: TestPreferences) => void;
  readonly refuse: () => void;
  seen: TestPreferences | undefined;
}

/** A server that handles requests and answers them in the order that the test picks. */
class SlowServer {
  values = INITIAL;
  nextFails = false;
  readonly open: Request[] = [];

  readonly store: PreferenceStore<TestPreferences> = {
    read: () => this.#request({}),
    patch: (patch) => this.#request(patch),
  };

  /** Handles one request, but never before an older one for the same key. */
  handle(pick: number): void {
    const waiting = this.open.filter(({ seen }) => seen === undefined);
    const ready = waiting.filter((request, index) => {
      const older = waiting.slice(0, index).flatMap(({ patch }) => Object.keys(patch));
      return Object.keys(request.patch).every((key) => !older.includes(key));
    });
    const request = ready[pick % ready.length];
    if (request === undefined) return;
    if (!request.fails) this.values = { ...this.values, ...request.patch };
    request.seen = this.values;
  }

  answer(pick: number): void {
    const handled = this.open.filter(({ seen }) => seen !== undefined);
    const request = handled[pick % handled.length];
    if (request?.seen === undefined) return;
    this.open.splice(this.open.indexOf(request), 1);
    if (request.fails) request.refuse();
    else request.answer(request.seen);
  }

  #request(patch: Partial<TestPreferences>): Promise<TestPreferences> {
    const fails = this.nextFails;
    return new Promise((resolve, reject) => {
      this.open.push({
        patch,
        fails,
        answer: resolve,
        refuse: () => {
          reject(new Error('offline'));
        },
        seen: undefined,
      });
    });
  }
}

async function settled(): Promise<void> {
  for (let tick = 0; tick < SETTLE_TICKS; tick += 1) await Promise.resolve();
}

const step = fc.oneof(
  fc.record({ kind: fc.constant('read' as const) }),
  fc.record({
    kind: fc.constant('update' as const),
    key: fc.constantFrom(...KEYS),
    fails: fc.boolean(),
  }),
  fc.record({ kind: fc.constantFrom('handle' as const, 'answer' as const), pick: fc.nat() }),
);

describe.each(['optimistic', 'serialized'] as const)('%s preferences', (updateMode) => {
  function start() {
    const server = new SlowServer();
    const controller = createPreferenceController({
      definitions,
      store: server.store,
      onVisibleChange: () => undefined,
      updateMode,
    });
    return { server, controller };
  }

  it('keeps an update when the read that started before it answers after it', async () => {
    const { server, controller } = start();
    const reading = controller.hydrate();
    server.handle(0);
    const updating = controller.update({ theme: 2 });
    await settled();
    server.handle(0);
    server.answer(1);
    await updating;
    server.answer(0);
    await reading;

    expect(controller.getState().values).toEqual({ ...INITIAL, theme: 2 });
  });

  it.each(['before', 'after'] as const)(
    'keeps an update when an overlapping read fails %s it',
    async (order) => {
      const { server, controller } = start();
      server.nextFails = true;
      const reading = controller.hydrate();
      server.nextFails = false;
      const updating = controller.update({ theme: 2 });
      server.handle(0);
      server.handle(0);
      const failed = expect(reading).rejects.toThrow('offline');
      server.answer(order === 'before' ? 0 : 1);
      await settled();
      server.answer(0);
      await failed;
      await updating;

      expect(controller.getState().values).toEqual({ ...INITIAL, theme: 2 });
    },
  );

  it('shows the values of an older read when a newer read fails', async () => {
    const { server, controller } = start();
    const older = controller.hydrate();
    server.nextFails = true;
    const newer = expect(controller.hydrate()).rejects.toThrow('offline');
    server.handle(0);
    server.handle(0);
    server.answer(1);
    await newer;
    server.answer(0);
    await older;

    expect(controller.getState().values).toEqual(INITIAL);
  });

  it('shows what the server holds once every request is answered', async () => {
    await fc.assert(
      fc.asyncProperty(fc.array(step, { maxLength: MAX_STEPS }), async (steps) => {
        const { server, controller } = start();
        const calls: Promise<unknown>[] = [];
        const call = (promise: Promise<unknown>) => {
          calls.push(Promise.allSettled([promise]));
        };
        call(controller.hydrate());
        let value = INITIAL.theme;
        for (const next of steps) {
          server.nextFails = next.kind === 'update' && next.fails;
          if (next.kind === 'read') call(controller.hydrate());
          if (next.kind === 'update') call(controller.update({ [next.key]: (value += 1) }));
          if (next.kind === 'handle') server.handle(next.pick);
          if (next.kind === 'answer') server.answer(next.pick);
          await settled();
        }
        server.nextFails = false;
        while (server.open.length > 0) {
          server.handle(0);
          server.answer(0);
          await settled();
        }
        await Promise.all(calls);

        expect(controller.getState().values).toEqual(server.values);
      }),
      { numRuns: RUNS },
    );
  });
});
