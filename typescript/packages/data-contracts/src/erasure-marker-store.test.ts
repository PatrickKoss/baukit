import { describe, expect, it } from 'vitest';

import { InMemoryProfileErasureMarkers, StoredProfileErasureMarkers } from './erasure-marker.js';

function overStorage(stored: Map<string, string>) {
  return new StoredProfileErasureMarkers(
    {
      get: (key) => Promise.resolve(stored.get(key) ?? null),
      set: (key, value) => Promise.resolve(void stored.set(key, value)),
      delete: (key) => Promise.resolve(void stored.delete(key)),
    },
    (subject) => Promise.resolve(subject),
  );
}

describe.each([
  ['memory', (stored: Map<string, string>) => new InMemoryProfileErasureMarkers(stored)],
  ['a key-value storage', overStorage],
] as const)('erasure marks in %s', (_name, open) => {
  it('go from asked to confirmed and never back', async () => {
    const stored = new Map<string, string>();
    const store = open(stored);
    await expect(store.stageOf('a')).resolves.toBeUndefined();

    await store.mark('a', 'asked');
    await expect(open(stored).stageOf('a')).resolves.toBe('asked');
    await store.mark('a', 'confirmed');
    await store.mark('a', 'asked');

    await expect(open(stored).stageOf('a')).resolves.toBe('confirmed');
    await expect(store.stageOf('b')).resolves.toBeUndefined();
  });

  it('never replace confirmed with asked when both marks run together', async () => {
    const stored = new Map<string, string>();
    const store = open(stored);

    await Promise.all([store.mark('a', 'asked'), store.mark('a', 'confirmed')]);

    await expect(open(stored).stageOf('a')).resolves.toBe('confirmed');
  });

  it('are gone after a clear, also when there was none', async () => {
    const store = open(new Map());
    await store.clear('a');
    await store.mark('a', 'confirmed');
    await store.clear('a');
    await expect(store.stageOf('a')).resolves.toBeUndefined();
  });

  it.each(['1', '', 'something newer'])('read as asked when stored as "%s"', async (value) => {
    await expect(open(new Map([['a', value]])).stageOf('a')).resolves.toBe('asked');
  });
});
