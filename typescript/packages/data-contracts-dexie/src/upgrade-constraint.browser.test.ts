import { Dexie } from 'dexie';
import { expect, it } from 'vitest';

function hasConstraintError(cause: unknown): boolean {
  let candidate: unknown = cause;
  const visited = new Set<unknown>();
  while (candidate !== null && candidate !== undefined && !visited.has(candidate)) {
    visited.add(candidate);
    if (typeof candidate === 'object' && Reflect.get(candidate, 'name') === 'ConstraintError') {
      return true;
    }
    candidate =
      typeof candidate === 'object'
        ? (Reflect.get(candidate, 'cause') ?? Reflect.get(candidate, 'inner'))
        : undefined;
  }
  return false;
}

async function seedDuplicateSlugs(name: string): Promise<void> {
  const v1 = new Dexie(name);
  v1.version(1).stores({ items: 'id' });
  await v1.open();
  await v1.table('items').bulkPut([
    { id: 'a', slug: 'duplicate' },
    { id: 'b', slug: 'duplicate' },
  ]);
  v1.close();
}

it('keeps ConstraintError when a native request at the start of upgrade suppresses propagation', async () => {
  const name = `baukit-upgrade-constraint-${crypto.randomUUID()}`;
  await seedDuplicateSlugs(name);

  const v2 = new Dexie(name);
  v2.version(1).stores({ items: 'id' });
  v2.version(2)
    .stores({ items: 'id, &slug' })
    .upgrade(async (tx) => {
      const probe = tx.idbtrans.objectStore('items').count();
      probe.onerror = (event) => {
        event.preventDefault();
        event.stopPropagation();
      };
      await tx.table('items').toArray();
    });

  let caught: unknown;
  try {
    await v2.open();
  } catch (cause) {
    caught = cause;
  } finally {
    v2.close();
    await Dexie.delete(name);
  }

  expect(caught).toBeDefined();
  expect(hasConstraintError(caught)).toBe(true);
});
