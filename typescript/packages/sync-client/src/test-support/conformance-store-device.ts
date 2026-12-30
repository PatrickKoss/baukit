import {
  applyPulledRows,
  type JsonValue,
  MAX_PAGE_SIZE,
  type PulledRow,
  type ReentrantStorageTransaction,
  RowRefusedError,
  type StoredRecord,
  type TransactionalStorageStore,
} from '@baukit/data-contracts';
import { isRecord } from '@baukit/type-guards';

import type {
  SyncConformanceAdapter,
  SyncConformanceChange,
  SyncConformanceLocalApplyOptions,
  SyncConformanceRejection,
  SyncConformanceRow,
} from '../conformance.js';
import {
  createServer,
  type FakeCursor,
  fakeFullResync,
  type FakePullResponse,
  type FakePushRequest,
  type FakePushResponse,
  fakeServer,
  type FakeServer,
  fakeWire,
  ZERO_CURSOR,
} from './conformance-fake.js';
import {
  FakeAppVersion,
  type FakeRefusal,
  type FakeStoredRow,
  rowKey,
  UNIQUE_VALUE_TYPE,
  UNKNOWN_TYPE,
} from './conformance-fake-refused.js';

export interface DeviceRecord extends StoredRecord, FakeStoredRow {}

type Store = TransactionalStorageStore<DeviceRecord>;
type Context = ReentrantStorageTransaction<DeviceRecord>;

interface Device {
  readonly app: FakeAppVersion;
  readonly store: Store;
  resetCount: number;
  resetSafe: boolean;
}

interface Outbox {
  readonly pending: readonly SyncConformanceChange[];
  readonly rejected: readonly SyncConformanceRejection[];
}

const REFUSALS = {
  unreadable: 'invalid',
  missing_reference: 'missing_reference',
  conflict: 'conflict',
} as const satisfies Record<FakeRefusal, string>;

const OUTBOX = 'outbox';
const CURSOR = 'cursor';

async function readJson<T>(context: Pick<Store, 'keyValues'>, key: string, empty: T): Promise<T> {
  const stored = await context.keyValues.get(key);
  return typeof stored === 'string' ? (JSON.parse(stored) as T) : empty;
}

function writeJson(context: Context, key: string, value: unknown): Promise<void> {
  const json: JsonValue = JSON.stringify(value);
  return context.keyValues.set(key, json);
}

function readOutbox(context: Pick<Store, 'keyValues'>): Promise<Outbox> {
  return readJson(context, OUTBOX, { pending: [], rejected: [] });
}

async function readRows(context: Pick<Store, 'records'>): Promise<Map<string, DeviceRecord>> {
  const rows = new Map<string, DeviceRecord>();
  let cursor: string | null = null;
  do {
    const page: Awaited<ReturnType<Store['records']['list']>> = await context.records.list({
      cursor,
      limit: MAX_PAGE_SIZE,
    });
    for (const record of page.items) rows.set(record.id, record);
    cursor = page.nextCursor;
  } while (cursor !== null);
  return rows;
}

function pulledRow({ row, revision }: FakeStoredRow): PulledRow {
  return { type: row.entityType, id: row.entityId, revision, content: { ...row } };
}

function conformanceRow({ type, id, content }: PulledRow): SyncConformanceRow {
  if (!isRecord(content)) throw new RowRefusedError('invalid');
  const { value, logicalTime, deleted } = content;
  if (typeof logicalTime !== 'number' || (typeof value !== 'string' && value !== null)) {
    throw new RowRefusedError('invalid');
  }
  return { entityType: type, entityId: id, value, logicalTime, deleted: deleted === true };
}

interface ServerRows extends SyncConformanceLocalApplyOptions {
  readonly changes: readonly FakeStoredRow[];
  readonly hasMore: boolean;
}

/** Applies rows of the server the way a product does, with `applyPulledRows`. */
async function applyServerRows(
  { app }: Device,
  transaction: Context,
  { changes, hasMore, failAfterChanges = Infinity }: ServerRows,
): Promise<void> {
  const { pending } = await readOutbox(transaction);
  const edited = new Set(pending.map(rowKey));
  let applied = 0;
  await applyPulledRows({
    transaction,
    rows: changes.map(pulledRow),
    pullCompleted: !hasMore,
    appVersion: app.name,
    applyRow: async (context, pulled) => {
      applied += 1;
      const row = conformanceRow(pulled);
      const rows = await readRows(context);
      const refusal = app.refusalOf(row, rows);
      if (refusal !== undefined) throw new RowRefusedError(REFUSALS[refusal]);
      const id = rowKey(row);
      const lead = row.logicalTime - (rows.get(id)?.row.logicalTime ?? -1);
      if (lead > 0 || (lead === 0 && !edited.has(id))) {
        await context.records.put({ id, row, revision: pulled.revision });
      }
      if (applied >= failAfterChanges) {
        throw new Error('injected local transaction failure');
      }
    },
    releaseUniqueValues: async (context, { type, id }) => {
      const record = await context.records.get(rowKey({ entityType: type, entityId: id }));
      if (record === undefined) return;
      await context.records.put({ ...record, row: { ...record.row, value: `released:${id}` } });
    },
  });
}

type DeviceAdapter = SyncConformanceAdapter<
  Device,
  FakeServer,
  SyncConformanceChange,
  FakePushRequest,
  FakePushResponse,
  FakePullResponse,
  FakeStoredRow,
  FakeCursor
>;

const outbox: DeviceAdapter['outbox'] = {
  enqueue: ({ store }, change) =>
    store.withTransaction(async (context) => {
      const { entityType, entityId, value, logicalTime, operation } = change;
      const id = rowKey(change);
      const known = await context.records.get(id);
      const row = { entityType, entityId, value, logicalTime, deleted: operation === 'delete' };
      await context.records.put({ id, row, revision: known?.revision ?? 0 });
      const { pending, rejected } = await readOutbox(context);
      await writeJson(context, OUTBOX, { pending: [...pending, change], rejected });
    }),
  listPending: async ({ store }) => (await readOutbox(store)).pending,
  pendingId: ({ changeId }) => changeId,
  listRejected: async ({ store }) => (await readOutbox(store)).rejected,
};

const local: DeviceAdapter['local'] = {
  readCursor: ({ store }) => readJson(store, CURSOR, ZERO_CURSOR),
  applyPullPage: (device, page, options) =>
    device.store.withTransaction(async (context) => {
      await applyServerRows(device, context, { ...page, ...options });
      await writeJson(context, CURSOR, page.nextCursor);
    }),
  snapshot: async ({ store }) => [...(await readRows(store)).values()].map(({ row }) => row),
  readPendingState: async ({ store }) => {
    const { length } = (await readOutbox(store)).pending;
    return { pending: length > 0, pendingCount: length };
  },
  applySubmittedBatchOutcome: (device, outcome) =>
    device.store.withTransaction(async (context) => {
      const settled = new Set(outcome.acknowledged.map(({ changeId }) => changeId));
      const { pending, rejected } = await readOutbox(context);
      await writeJson(context, OUTBOX, {
        pending: pending.filter(({ changeId }) => !settled.has(changeId)),
        rejected: [...rejected, ...outcome.rejected],
      });
      const changes = outcome.rejectedRows ?? [];
      await applyServerRows(device, context, { changes, hasMore: true });
    }),
};

async function resetDevice({ store }: Device, failAfterRows: number | undefined): Promise<void> {
  await store.withTransaction(async (context) => {
    const { pending, rejected } = await readOutbox(context);
    const preserved = new Set([...pending, ...rejected].map(rowKey));
    let removed = 0;
    for (const id of (await readRows(context)).keys()) {
      if (preserved.has(id)) continue;
      await context.records.delete(id);
      removed += 1;
      if (removed === failAfterRows) throw new Error('injected full-resync reset failure');
    }
    await context.refusedRows.clear();
    await writeJson(context, CURSOR, ZERO_CURSOR);
  });
}

/** Exchanges the rows for those of a full pull. Only rows that changed are written. */
async function swapDevice(
  device: Device,
  changes: readonly FakeStoredRow[],
  cursor: FakeCursor,
  failBeforeCommit: boolean,
): Promise<void> {
  const { app, store } = device;
  await store.withTransaction(async (context) => {
    const { pending, rejected } = await readOutbox(context);
    const edited = new Set(pending.map(rowKey));
    const local = await readRows(context);
    const incoming = new Map(changes.map((change) => [rowKey(change.row), change]));
    const kept = new Set([...incoming.keys(), ...edited, ...rejected.map(rowKey)]);
    const gone = [...local.keys()].filter((id) => !kept.has(id));

    const changed = [...incoming].filter(
      ([id, { row }]) => JSON.stringify(row) !== JSON.stringify(local.get(id)?.row),
    );
    const isReadable = ([, { row }]: [string, FakeStoredRow]): boolean =>
      app.refusalOf(row, incoming) === undefined;
    const written = changed.filter(isReadable).filter(([id, { row }]) => {
      const lead = row.logicalTime - (local.get(id)?.row.logicalTime ?? -1);
      return lead > 0 || (lead === 0 && !edited.has(id));
    });
    const others = changed.filter((entry) => !isReadable(entry)).map(([, change]) => change);

    await context.refusedRows.clear();
    await context.records.deleteMany(gone);
    await context.records.putMany(written.map(([id, change]) => ({ id, ...change })));
    await applyServerRows(device, context, { changes: others, hasMore: false });
    await writeJson(context, CURSOR, cursor);
    if (failBeforeCommit) throw new Error('injected swap failure');
  });
}

/** Two devices with a real store behind the port, against the in-memory server. */
export function storeAdapter(openStore: () => Promise<Store>): DeviceAdapter {
  const resync = fakeFullResync(new Set());
  const openDevice = async (): Promise<Device> => ({
    app: new FakeAppVersion(),
    store: await openStore(),
    resetCount: 0,
    resetSafe: true,
  });
  return {
    createScenario: async () => ({
      clients: [await openDevice(), await openDevice()],
      server: createServer(),
    }),
    disposeScenario: async ({ clients }) => {
      for (const { store } of clients) await store.close();
    },
    outbox,
    local,
    wire: fakeWire,
    server: fakeServer(false, new Set()),
    refusedRows: {
      list: async ({ store }) =>
        (await store.refusedRows.list()).map(({ type, id }) => ({
          entityType: type,
          entityId: id,
        })),
      refuse: ({ app }, row) => {
        app.refuse(row);
      },
      updateApp: ({ app }) => {
        app.update();
      },
      unknownType: UNKNOWN_TYPE,
      uniqueValueType: UNIQUE_VALUE_TYPE,
    },
    fullResync: {
      zeroCursor: resync.zeroCursor,
      decodeStaleCursor: (error) => resync.decodeStaleCursor(error),
      purgeTombstones: (server, rows) => resync.purgeTombstones(server, rows),
      rejectNextZeroCursor: (server, horizon) => resync.rejectNextZeroCursor(server, horizon),
      isResetSafe: ({ resetSafe }) => resetSafe,
      setResetSafe: (device, safe) => {
        device.resetSafe = safe;
      },
      reset: async (device, _stale, options) => {
        device.resetCount += 1;
        await resetDevice(device, options?.failAfterRows);
      },
      readResetCount: ({ resetCount }) => resetCount,
      swap: (device, changes, cursor, options) =>
        swapDevice(device, changes, cursor, options?.failBeforeCommit === true),
    },
  };
}
