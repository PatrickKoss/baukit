import { describe, expect, it } from 'vitest';

import { createPreferenceController, type PreferenceRegistry } from './index.js';
import type { PreferenceStore } from './store.js';

interface TestPreferences {
  readonly theme: string;
  readonly language: string;
}

const INITIAL: TestPreferences = { theme: 'system', language: 'system' };
const SETTLE_TICKS = 20;

class Gate {
  open: () => void = () => undefined;
  readonly opened = new Promise<void>((resolve) => {
    this.open = resolve;
  });
}

/** A store that takes over a patch only once the gate of its theme is open. */
class SlowStore implements PreferenceStore<TestPreferences> {
  values = INITIAL;
  readonly slow = new Map<string, Gate>();
  readonly refused = new Set<string>();

  read(): Promise<TestPreferences> {
    return Promise.resolve(this.values);
  }

  async patch(patch: Partial<TestPreferences>): Promise<TestPreferences> {
    const theme = patch.theme ?? '';
    await this.slow.get(theme)?.opened;
    if (this.refused.has(theme)) throw new Error('refused');
    this.values = { ...this.values, ...patch };
    return this.values;
  }
}

function start(preview?: (theme: string) => Promise<void>) {
  const definitions: PreferenceRegistry<TestPreferences> = {
    theme: {
      key: 'theme',
      defaultValue: 'system',
      normalize: String,
      scope: 'synced',
      ...(preview && {
        sideEffect: {
          mode: 'preview-with-rollback',
          onError: 'report',
          preview: ({ value }) => preview(value),
          rollback: () => undefined,
        },
      }),
    },
    language: {
      key: 'language',
      defaultValue: 'system',
      normalize: String,
      scope: 'synced',
    },
  };
  const store = new SlowStore();
  const first = new Gate();
  const controller = createPreferenceController({
    definitions,
    store,
    onVisibleChange: () => undefined,
  });
  return { controller, store, first };
}

async function settled(): Promise<void> {
  for (let tick = 0; tick < SETTLE_TICKS; tick += 1) await Promise.resolve();
}

describe('two updates of the same preference', () => {
  it('stores and shows the last choice when the store takes longer for the first', async () => {
    const { controller, store, first } = start();
    await controller.hydrate();
    store.slow.set('dark', first);

    const dark = controller.update({ theme: 'dark' });
    const light = controller.update({ theme: 'light' });
    expect(controller.getState().values.theme).toBe('light');
    await settled();
    first.open();
    await Promise.all([dark, light]);

    expect(store.values.theme).toBe('light');
    expect(controller.getState().values.theme).toBe('light');
  });

  it('stores and shows the last choice when the first preview takes longer', async () => {
    const { controller, store, first } = start((theme) =>
      theme === 'dark' ? first.opened : Promise.resolve(),
    );
    await controller.hydrate();

    const dark = controller.update({ theme: 'dark' });
    const light = controller.update({ theme: 'light' });
    await settled();
    first.open();
    await Promise.all([dark, light]);

    expect(store.values.theme).toBe('light');
    expect(controller.getState().values.theme).toBe('light');
  });

  it('stores the last choice after the first write fails', async () => {
    const { controller, store, first } = start();
    await controller.hydrate();
    store.slow.set('dark', first);
    store.refused.add('dark');

    const dark = expect(controller.update({ theme: 'dark' })).rejects.toThrow('refused');
    const light = controller.update({ theme: 'light' });
    first.open();
    await dark;
    await light;

    expect(store.values.theme).toBe('light');
    expect(controller.getState().values.theme).toBe('light');
  });

  it('does not hold up another preference', async () => {
    const { controller, store, first } = start();
    await controller.hydrate();
    store.slow.set('dark', first);

    const dark = controller.update({ theme: 'dark' });
    await controller.update({ language: 'de' });
    expect(store.values).toEqual({ theme: 'system', language: 'de' });
    first.open();
    await dark;

    expect(store.values).toEqual({ theme: 'dark', language: 'de' });
  });

  it('stores the last choice for the identity that made it after a switch', async () => {
    const { controller, store, first } = start();
    await controller.hydrate();
    store.slow.set('dark', first);
    const next = new SlowStore();

    const dark = controller.update({ theme: 'dark' });
    const light = controller.update({ theme: 'light' });
    await controller.switchIdentity(next);
    first.open();
    await Promise.all([dark, light]);

    expect(store.values.theme).toBe('light');
    expect(next.values).toEqual(INITIAL);
    expect(controller.getState().values).toEqual(INITIAL);
  });
});
