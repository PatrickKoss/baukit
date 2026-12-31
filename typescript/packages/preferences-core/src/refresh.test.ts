import { describe, expect, it, vi } from 'vitest';

import {
  createPreferenceController,
  type PreferenceRegistry,
  type PreferenceUpdateMode,
} from './index.js';
import { InMemoryPreferenceStore, type PreferenceStore } from './store.js';

interface TestPreferences {
  readonly theme: string;
  readonly language: string;
}

const INITIAL: TestPreferences = { theme: 'system', language: 'system' };
const SYNCED: TestPreferences = { theme: 'dark', language: 'de' };

interface OpenRead {
  readonly answer: (values?: TestPreferences) => void;
  readonly refuse: () => void;
}

/** A store whose reads wait for the test once `holdReads` is set. */
class HeldStore implements PreferenceStore<TestPreferences> {
  values = INITIAL;
  holdReads = false;
  readonly reads: OpenRead[] = [];

  read(): Promise<TestPreferences> {
    if (!this.holdReads) return Promise.resolve(this.values);
    return new Promise((resolve, reject) => {
      this.reads.push({
        answer: (values = this.values) => {
          resolve(values);
        },
        refuse: () => {
          reject(new Error('offline'));
        },
      });
    });
  }

  patch(patch: Partial<TestPreferences>): Promise<TestPreferences> {
    this.values = { ...this.values, ...patch };
    return Promise.resolve(this.values);
  }
}

describe.each<PreferenceUpdateMode>(['optimistic', 'serialized'])(
  'refresh of %s preferences',
  (updateMode) => {
    async function hydrated() {
      const sideEffect = vi.fn();
      const definitions: PreferenceRegistry<TestPreferences> = {
        theme: {
          key: 'theme',
          defaultValue: 'system',
          normalize: (value) => (typeof value === 'string' ? value : 'system'),
          scope: 'synced',
          sideEffect: { mode: 'after-persistence', onError: 'report', run: sideEffect },
        },
        language: {
          key: 'language',
          defaultValue: 'system',
          normalize: (value) => (typeof value === 'string' ? value : 'system'),
          scope: 'synced',
        },
      };
      const published = vi.fn<(values: TestPreferences) => void>();
      const store = new HeldStore();
      const controller = createPreferenceController({
        definitions,
        store,
        onVisibleChange: published,
        updateMode,
      });
      await controller.hydrate();
      published.mockClear();
      return { controller, published, sideEffect, store };
    }

    it('shows values that something else wrote to the store, without side effects', async () => {
      const { controller, published, sideEffect, store } = await hydrated();
      store.values = SYNCED;

      await expect(controller.refresh()).resolves.toEqual(SYNCED);

      expect(published.mock.calls).toEqual([[SYNCED]]);
      expect(controller.getState()).toMatchObject({ values: SYNCED, status: 'ready', error: null });
      expect(sideEffect).not.toHaveBeenCalled();
    });

    it('stays ready while it reads', async () => {
      const { controller, published, store } = await hydrated();
      store.holdReads = true;

      const refreshing = controller.refresh();
      expect(controller.getState().status).toBe('ready');
      expect(published).not.toHaveBeenCalled();
      store.reads[0]?.answer(SYNCED);
      await refreshing;

      expect(controller.getState().status).toBe('ready');
    });

    it('publishes nothing when the store holds the shown values', async () => {
      const { controller, published } = await hydrated();
      const shown = controller.getState().values;

      await expect(controller.refresh()).resolves.toBe(shown);

      expect(published).not.toHaveBeenCalled();
    });

    it('keeps an update that ran during the read and takes over the other values', async () => {
      const { controller, store } = await hydrated();
      store.values = SYNCED;
      store.holdReads = true;

      const refreshing = controller.refresh();
      await controller.update({ theme: 'light' });
      store.reads[0]?.answer(SYNCED);

      const expected = { theme: 'light', language: 'de' };
      await expect(refreshing).resolves.toEqual(expected);
      expect(controller.getState().values).toEqual(expected);
    });

    it('keeps an update that started before the read and ends after it', async () => {
      const { controller, store } = await hydrated();
      let finishWrite: () => void = () => undefined;
      vi.spyOn(store, 'patch').mockImplementation(
        (patch) =>
          new Promise((resolve) => {
            finishWrite = () => {
              resolve({ ...SYNCED, ...patch });
            };
          }),
      );

      const updating = controller.update({ theme: 'light' });
      store.values = SYNCED;
      await controller.refresh();
      expect(controller.getState().values.language).toBe('de');
      expect(controller.getStoredValues()).toEqual(SYNCED);
      finishWrite();
      await updating;

      expect(controller.getState().values).toEqual({ theme: 'light', language: 'de' });
      expect(controller.getStoredValues()).toEqual({ theme: 'light', language: 'de' });
    });

    it('publishes nothing from a read that started before an identity switch', async () => {
      const { controller, published, store } = await hydrated();
      store.holdReads = true;
      const other: TestPreferences = { theme: 'light', language: 'en' };

      const refreshing = controller.refresh();
      await controller.switchIdentity(new InMemoryPreferenceStore(INITIAL, other));
      published.mockClear();
      store.reads[0]?.answer(SYNCED);

      await expect(refreshing).resolves.toEqual(other);
      expect(published).not.toHaveBeenCalled();
      expect(controller.getState()).toMatchObject({ values: other, status: 'ready' });
    });

    it('rejects a failed read, keeps the shown values and works afterwards', async () => {
      const { controller, published, store } = await hydrated();
      await controller.update({ theme: 'light' });
      const before = controller.getState();
      published.mockClear();
      store.holdReads = true;

      const refreshing = controller.refresh();
      store.reads[0]?.refuse();

      await expect(refreshing).rejects.toThrow('offline');
      expect(controller.getState()).toEqual(before);
      expect(published).not.toHaveBeenCalled();
      store.holdReads = false;
      store.values = SYNCED;
      await expect(controller.refresh()).resolves.toEqual(SYNCED);
    });

    it('shows the newer read when two refreshes answer in the wrong order', async () => {
      const { controller, store } = await hydrated();
      store.holdReads = true;

      const older = controller.refresh();
      const newer = controller.refresh();
      store.reads[1]?.answer(SYNCED);
      await newer;
      store.reads[0]?.answer(INITIAL);
      await older;

      expect(controller.getState().values).toEqual(SYNCED);
    });

    it('leaves a running hydration to finish the status', async () => {
      const { controller, store } = await hydrated();
      store.holdReads = true;

      const hydrating = controller.hydrate();
      const refreshing = controller.refresh();
      store.reads[1]?.answer(SYNCED);
      await refreshing;
      expect(controller.getState()).toMatchObject({ values: SYNCED, status: 'hydrating' });
      store.reads[0]?.answer(INITIAL);
      await hydrating;

      expect(controller.getState()).toMatchObject({ values: SYNCED, status: 'ready' });
    });

    it('publishes nothing after stop', async () => {
      const { controller, published, store } = await hydrated();
      store.values = SYNCED;
      controller.stop();

      await expect(controller.refresh()).resolves.toEqual(SYNCED);

      expect(published).not.toHaveBeenCalled();
    });
  },
);
