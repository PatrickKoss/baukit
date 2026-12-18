import { Dexie, type Table } from 'dexie';
import { IDBFactory, IDBKeyRange } from 'fake-indexeddb';
import fc from 'fast-check';
import { describe, it } from 'vitest';

import { checkPassCursor, FULL_RESYNC_CURSOR, pagePassHorizon } from './pull-pass.js';
import { rankPushBatch, validatePushOutcomeCoverage } from './push-batch.js';

const ENTITY = 'note';
const IDS = ['a', 'b', 'c', 'd'] as const;
const RUNS = 200;
const MAX_COMMANDS = 40;
const PROPERTY_TIMEOUT_MS = 60_000;

type Value = number | null;

interface Change {
  changeId: string;
  entityType: string;
  entityId: string;
  value: Value;
}

interface Cursor {
  revision: number;
  pass: number | null;
}

/** The client's local port: rows, the outbox and the pull cursor. */
interface LocalStore {
  rows(): Promise<Map<string, number>>;
  put(id: string, value: Value): Promise<void>;
  clearRows(): Promise<void>;
  enqueue(change: Change): Promise<void>;
  pending(): Promise<Change[]>;
  ack(changeIds: readonly string[]): Promise<void>;
  cursor(): Promise<Cursor>;
  setCursor(cursor: Cursor): Promise<void>;
  close(): Promise<void>;
}

function memoryStore(): LocalStore {
  const rows = new Map<string, number>();
  let outbox: Change[] = [];
  let cursor: Cursor = { revision: 0, pass: null };
  return {
    rows: () => Promise.resolve(new Map(rows)),
    put: (id, value) => {
      if (value === null) rows.delete(id);
      else rows.set(id, value);
      return Promise.resolve();
    },
    clearRows: () => {
      rows.clear();
      return Promise.resolve();
    },
    enqueue: (change) => {
      outbox.push(change);
      return Promise.resolve();
    },
    pending: () => Promise.resolve([...outbox]),
    ack: (changeIds) => {
      outbox = outbox.filter((change) => !changeIds.includes(change.changeId));
      return Promise.resolve();
    },
    cursor: () => Promise.resolve(cursor),
    setCursor: (next) => {
      cursor = next;
      return Promise.resolve();
    },
    close: () => Promise.resolve(),
  };
}

interface RowRecord {
  id: string;
  value: number;
}

interface OutboxRecord extends Change {
  seq?: number;
}

interface CursorRecord extends Cursor {
  key: string;
}

class SyncDatabase extends Dexie {
  rows!: Table<RowRecord, string>;
  outbox!: Table<OutboxRecord, number>;
  meta!: Table<CursorRecord, string>;

  constructor(name: string) {
    super(name, { indexedDB: new IDBFactory(), IDBKeyRange });
    this.version(1).stores({ rows: '&id', outbox: '++seq, &changeId', meta: '&key' });
  }
}

let databases = 0;

function dexieStore(): LocalStore {
  databases += 1;
  const db = new SyncDatabase(`sync-model-${String(databases)}`);
  return {
    rows: async () => new Map((await db.rows.toArray()).map((row) => [row.id, row.value])),
    put: async (id, value) => {
      if (value === null) await db.rows.delete(id);
      else await db.rows.put({ id, value });
    },
    clearRows: () => db.rows.clear(),
    enqueue: async (change) => {
      await db.outbox.add({ ...change });
    },
    pending: async () =>
      (await db.outbox.orderBy('seq').toArray()).map(
        ({ changeId, entityType, entityId, value }) => ({
          changeId,
          entityType,
          entityId,
          value,
        }),
      ),
    ack: async (changeIds) => {
      await db.outbox
        .where('changeId')
        .anyOf([...changeIds])
        .delete();
    },
    cursor: async () => {
      const stored = await db.meta.get('cursor');
      return stored === undefined
        ? { revision: 0, pass: null }
        : { revision: stored.revision, pass: stored.pass };
    },
    setCursor: async (cursor) => {
      await db.meta.put({ key: 'cursor', ...cursor });
    },
    close: () => {
      db.close();
      return Promise.resolve();
    },
  };
}

interface ServerRow {
  value: Value;
  revision: number;
}

interface PullPage {
  rows: { id: string; value: Value; revision: number }[];
  next: number;
  pass: number | null;
  more: boolean;
}

/** The server half of the protocol, with tombstones and a purge horizon. */
class Server {
  revision = 0;
  horizon = 0;
  readonly rows = new Map<string, ServerRow>();

  write(id: string, value: Value): void {
    this.revision += 1;
    this.rows.set(id, { value, revision: this.revision });
  }

  purge(): void {
    let purged = false;
    for (const [id, row] of this.rows) {
      if (row.value === null) {
        this.rows.delete(id);
        purged = true;
      }
    }
    if (purged) this.horizon = this.revision;
  }

  push(changes: readonly Change[]): { entityId: string }[] {
    return changes.map((change) => {
      this.write(change.entityId, change.value);
      return { entityId: change.entityId };
    });
  }

  pull(cursor: Cursor, pageSize: number): PullPage | 'resync_required' {
    if (checkPassCursor(cursor.revision, this.horizon, cursor.pass) !== 'accept') {
      return 'resync_required';
    }
    const newer = [...this.rows]
      .filter(([, row]) => row.revision > cursor.revision)
      .sort(([, left], [, right]) => left.revision - right.revision)
      .map(([id, row]) => ({ id, ...row }));
    const rows = newer.slice(0, pageSize);
    const next = rows.at(-1)?.revision ?? cursor.revision;
    return { rows, next, pass: pagePassHorizon(next, this.horizon), more: newer.length > pageSize };
  }
}

/** A client loop assembled from the package's push and pull helpers. */
class Client {
  private nextChange = 0;

  constructor(
    readonly local: LocalStore,
    readonly server: Server,
  ) {}

  async edit(id: string, value: Value): Promise<void> {
    this.nextChange += 1;
    await this.local.put(id, value);
    await this.local.enqueue({
      changeId: `c${String(this.nextChange)}`,
      entityType: ENTITY,
      entityId: id,
      value,
    });
  }

  async push(batchSize: number): Promise<void> {
    const batch = rankPushBatch(await this.local.pending(), { rank: () => 0, batchSize });
    const outcomes = this.server.push(batch.map((item) => item.change));
    validatePushOutcomeCoverage(
      batch.map((item) => item.change),
      outcomes,
      { submittedKey: (change) => change.entityId, outcomeKey: (outcome) => outcome.entityId },
    );
    await this.local.ack(batch.flatMap((item) => item.coveredChangeIds));
  }

  /** A pass from cursor zero rebuilds the rows, keeping unsent edits on top. */
  async pull(pageSize: number): Promise<void> {
    for (;;) {
      const cursor = await this.local.cursor();
      const pending = await this.local.pending();
      if (cursor.revision === FULL_RESYNC_CURSOR) await this.rebuild(pending);
      const page = this.server.pull(cursor, pageSize);
      const held = new Set(pending.map((change) => change.entityId));
      if (page === 'resync_required') {
        await this.local.setCursor({ revision: FULL_RESYNC_CURSOR, pass: null });
        continue;
      }
      for (const row of page.rows) {
        if (!held.has(row.id)) await this.local.put(row.id, row.value);
      }
      await this.local.setCursor({ revision: page.next, pass: page.pass });
      if (!page.more) return;
    }
  }

  private async rebuild(pending: readonly Change[]): Promise<void> {
    await this.local.clearRows();
    for (const change of pending) await this.local.put(change.entityId, change.value);
  }
}

interface Model {
  server: Map<string, number>;
  client: Map<string, number>;
  /** Unsent edits by entity, in first-queued order. */
  pending: Map<string, Value>;
}

function setValue(rows: Map<string, number>, id: string, value: Value): void {
  if (value === null) rows.delete(id);
  else rows.set(id, value);
}

async function expectMatches(model: Model, client: Client): Promise<void> {
  const rows = await client.local.rows();
  const pending = [...new Set((await client.local.pending()).map((change) => change.entityId))];
  const expectedRows = JSON.stringify([...model.client].sort());
  const actualRows = JSON.stringify([...rows].sort());
  if (actualRows !== expectedRows) throw new Error(`rows ${actualRows}, model ${expectedRows}`);
  const expectedPending = JSON.stringify([...model.pending.keys()]);
  if (JSON.stringify(pending) !== expectedPending) {
    throw new Error(`pending ${JSON.stringify(pending)}, model ${expectedPending}`);
  }
}

type Command = fc.AsyncCommand<Model, Client>;

const value = fc.option(fc.integer({ min: 1, max: 99 }), { nil: null });
const id = fc.constantFrom(...IDS);

class Edit implements Command {
  constructor(
    readonly id: string,
    readonly value: Value,
  ) {}
  check = () => true;
  async run(model: Model, client: Client): Promise<void> {
    await client.edit(this.id, this.value);
    setValue(model.client, this.id, this.value);
    model.pending.set(this.id, this.value);
    await expectMatches(model, client);
  }
  toString = () => `Edit(${this.id}, ${String(this.value)})`;
}

class ServerWrite implements Command {
  constructor(
    readonly id: string,
    readonly value: Value,
  ) {}
  check = () => true;
  async run(model: Model, client: Client): Promise<void> {
    client.server.write(this.id, this.value);
    setValue(model.server, this.id, this.value);
    await expectMatches(model, client);
  }
  toString = () => `ServerWrite(${this.id}, ${String(this.value)})`;
}

class Push implements Command {
  constructor(readonly batchSize: number) {}
  check = (model: Readonly<Model>) => model.pending.size > 0;
  async run(model: Model, client: Client): Promise<void> {
    await client.push(this.batchSize);
    for (const [entity, sent] of [...model.pending].slice(0, this.batchSize)) {
      setValue(model.server, entity, sent);
      model.pending.delete(entity);
    }
    await expectMatches(model, client);
  }
  toString = () => `Push(${String(this.batchSize)})`;
}

class Pull implements Command {
  constructor(readonly pageSize: number) {}
  check = () => true;
  async run(model: Model, client: Client): Promise<void> {
    await client.pull(this.pageSize);
    model.client = new Map(model.server);
    for (const [entity, local] of model.pending) setValue(model.client, entity, local);
    await expectMatches(model, client);
  }
  toString = () => `Pull(${String(this.pageSize)})`;
}

class Purge implements Command {
  check = () => true;
  async run(model: Model, client: Client): Promise<void> {
    client.server.purge();
    await expectMatches(model, client);
  }
  toString = () => 'Purge';
}

const commands = fc.commands(
  [
    fc.tuple(id, value).map(([entity, next]) => new Edit(entity, next)),
    fc.tuple(id, value).map(([entity, next]) => new ServerWrite(entity, next)),
    fc.integer({ min: 1, max: 3 }).map((size) => new Push(size)),
    fc.integer({ min: 1, max: 3 }).map((size) => new Pull(size)),
    fc.constant(new Purge()),
  ],
  { maxCommands: MAX_COMMANDS, size: 'max' },
);

describe.each([
  ['memory', memoryStore],
  ['Dexie', dexieStore],
] as const)('sync client against the %s store', (_name, open) => {
  it(
    'matches the reference model',
    async () => {
      await fc.assert(
        fc.asyncProperty(commands, async (steps) => {
          const local = open();
          try {
            await fc.asyncModelRun(
              () => ({
                model: { server: new Map(), client: new Map(), pending: new Map() },
                real: new Client(local, new Server()),
              }),
              steps,
            );
          } finally {
            await local.close();
          }
        }),
        { numRuns: RUNS },
      );
    },
    PROPERTY_TIMEOUT_MS,
  );
});
