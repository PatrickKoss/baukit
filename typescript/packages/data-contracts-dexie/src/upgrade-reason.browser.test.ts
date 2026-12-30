import { Dexie, type Transaction } from 'dexie';
import { afterEach, describe, expect, it } from 'vitest';

import { type DexieUpgrade, reportIndexFailure } from './upgrade-reason.js';

interface Item {
  readonly id: string;
  readonly slug: string;
  readonly isChecked?: boolean;
}

const OLD = { items: 'id' };
const UNIQUE = { items: 'id, &slug' };
const DUPLICATES: readonly Item[] = [
  { id: 'a', slug: 'same' },
  { id: 'b', slug: 'same' },
];
const MANY = Array.from({ length: 3000 }, (_, row) => ({
  id: `row-${String(row)}`,
  slug: `slug-${String(row)}`,
}));
const names: string[] = [];

afterEach(async () => {
  await Promise.all(names.splice(0).map((name) => Dexie.delete(name)));
});

async function upgradeWith(rows: readonly Item[], upgrade: DexieUpgrade): Promise<Dexie> {
  const name = `baukit-upgrade-reason-${crypto.randomUUID()}`;
  names.push(name);
  const old = new Dexie(name);
  old.version(1).stores(OLD);
  await old.table('items').bulkPut([...rows]);
  old.close();
  const next = new Dexie(name);
  next.version(1).stores(OLD);
  next.version(2).stores(UNIQUE).upgrade(upgrade);
  try {
    return await next.open();
  } catch (cause) {
    next.close();
    throw cause;
  }
}

const read = (transaction: Transaction) => transaction.table('items').toArray();
const check = (transaction: Transaction) =>
  transaction.table('items').toCollection().modify({ isChecked: true });

describe('an upgrade whose new unique index does not fit the stored rows', () => {
  it.each([
    ['reads', DUPLICATES, read],
    ['reads behind many rows', [...MANY, ...DUPLICATES], read],
    ['changes rows', DUPLICATES, check],
  ])('names the ConstraintError when the callback %s', async (_name, rows, upgrade) => {
    await expect(upgradeWith(rows, reportIndexFailure(upgrade))).rejects.toMatchObject({
      name: 'ConstraintError',
    });
  });

  it('hides the ConstraintError without the wrapper', async () => {
    await expect(upgradeWith(DUPLICATES, read)).rejects.toMatchObject({
      name: expect.stringMatching(/^(InvalidStateError|AbortError)$/u) as string,
    });
  });
});

describe('an upgrade that fits', () => {
  it('runs the callback with an active transaction', async () => {
    const database = await upgradeWith(
      MANY,
      reportIndexFailure(async (transaction) => {
        await check(transaction);
        await transaction.table('items').delete('row-0');
      }),
    );

    const rows = (await database.table('items').toArray()) as Item[];

    expect(rows).toHaveLength(MANY.length - 1);
    expect(rows.every(({ isChecked }) => isChecked === true)).toBe(true);
    database.close();
  });

  it('passes on the failure of the callback', async () => {
    const own = reportIndexFailure(() => {
      throw new RangeError('own');
    });

    await expect(upgradeWith(MANY, own)).rejects.toMatchObject({ name: 'RangeError' });
  });
});
