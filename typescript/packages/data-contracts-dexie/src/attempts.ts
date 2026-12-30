import type { MaybePromise } from '@baukit/data-contracts';
import {
  type DBCoreMutateRequest,
  type DBCoreMutateResponse,
  type DBCoreTable,
  type DBCoreTransaction,
  Dexie,
  type Transaction,
} from 'dexie';

/**
 * Between two layers of Dexie. Undoing a write clears the row cache at level -1. It runs none of
 * the product's hooks and skips the layers from level 0 on, which need Dexie's transaction zone.
 */
const MIDDLEWARE_LEVEL = -0.5;

type Undo = () => Promise<void>;
type Journal = Undo[];

/** The open attempts of each IndexedDB transaction, innermost last. */
const openAttempts = new WeakMap<object, Journal[]>();
const enabledDatabases = new WeakSet<Dexie>();

/**
 * Lets `dexieRowTransaction` undo the writes of one row in this database. IndexedDB has no
 * savepoints, so the database notes the old rows while an attempt is open. Call it before the
 * database opens.
 */
export function enableAttempts(database: Dexie): void {
  if (enabledDatabases.has(database)) return;
  if (database.isOpen()) throw new TypeError('Enable attempts before the database opens.');
  enabledDatabases.add(database);
  database.use({
    stack: 'dbcore',
    name: 'baukit-attempts',
    level: MIDDLEWARE_LEVEL,
    create: (core) => ({
      ...core,
      table: (name) => {
        const table = core.table(name);
        return { ...table, mutate: (request) => mutate(table, request) };
      },
    }),
  });
}

/** Runs `work` and undoes what it wrote in the transaction when it rejects. */
export async function attemptIn<TResult>(
  transaction: Transaction,
  work: () => MaybePromise<TResult>,
): Promise<TResult> {
  if (!enabledDatabases.has(transaction.db)) {
    throw new TypeError('Call enableAttempts(database) before the database opens.');
  }
  const journals = journalsOf(transaction.idbtrans);
  const journal: Journal = [];
  journals.push(journal);
  let result: TResult;
  try {
    result = await work();
  } catch (cause) {
    close(journals, journal);
    if (transaction.active) {
      for (const undo of journal.reverse()) await undo();
    }
    throw cause;
  }
  close(journals, journal);
  journals.at(-1)?.push(...journal);
  return result;
}

function journalsOf(transaction: object): Journal[] {
  const known = openAttempts.get(transaction);
  if (known !== undefined) return known;
  const journals: Journal[] = [];
  openAttempts.set(transaction, journals);
  return journals;
}

function close(journals: Journal[], journal: Journal): void {
  if (journals.pop() !== journal) {
    throw new TypeError('Attempts of one transaction must run one after another.');
  }
}

/** Stays in Dexie's own promises, because the layers above follow the transaction through them. */
function mutate(table: DBCoreTable, request: DBCoreMutateRequest): Promise<DBCoreMutateResponse> {
  const journal = openAttempts.get(request.trans)?.at(-1);
  if (journal === undefined) return table.mutate(request);
  return writtenKeys(table, request).then((keys): Promise<DBCoreMutateResponse> => {
    const known = keys.filter((key) => key !== undefined);
    return rowsAt(table, request.trans, known).then((before) => {
      const written: unknown[] = known;
      journal.push(() => restore(table, request.trans, written, before));
      return table.mutate(request).then((response) => {
        written.push(...generatedKeys(keys, response));
        return response;
      });
    });
  });
}

function writtenKeys(
  table: DBCoreTable,
  request: DBCoreMutateRequest,
): Promise<readonly unknown[]> {
  const { primaryKey } = table.schema;
  switch (request.type) {
    case 'add':
    case 'put':
      return Dexie.Promise.resolve<readonly unknown[]>(
        request.keys ??
          request.values.map((value: unknown): unknown => primaryKey.extractKey?.(value)),
      );
    case 'delete':
      return Dexie.Promise.resolve<readonly unknown[]>(request.keys);
    case 'deleteRange':
      return table
        .query({
          trans: request.trans,
          values: false,
          query: { index: primaryKey, range: request.range },
        })
        .then(({ result }) => [...(result as unknown[])]);
  }
}

/** Keys that IndexedDB made up for rows without one. */
function generatedKeys(
  keys: readonly unknown[],
  { results = [] }: DBCoreMutateResponse,
): readonly unknown[] {
  return results.filter((key: unknown, index) => key !== undefined && keys[index] === undefined);
}

function rowsAt(
  table: DBCoreTable,
  trans: DBCoreTransaction,
  keys: readonly unknown[],
): Promise<readonly unknown[]> {
  return table.getMany({ trans, keys: [...keys] });
}

/** Deletes first, so that a restored row never meets a unique value that the attempt moved. */
async function restore(
  table: DBCoreTable,
  trans: DBCoreTransaction,
  written: readonly unknown[],
  before: readonly unknown[],
): Promise<void> {
  if (written.length === 0) return;
  await table.mutate({ type: 'delete', trans, keys: [...written] });
  const rows = before.flatMap((value, index) =>
    value === undefined ? [] : [{ key: written[index], value }],
  );
  if (rows.length === 0) return;
  const isOutbound = table.schema.primaryKey.outbound === true;
  const { numFailures, failures } = await table.mutate({
    type: 'put',
    trans,
    values: rows.map(({ value }) => value),
    ...(isOutbound ? { keys: rows.map(({ key }) => key) } : {}),
  });
  if (numFailures > 0) throw new Dexie.BulkError('Undoing a refused row failed.', failures);
}
