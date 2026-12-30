import type {
  SyncConformanceAdapter,
  SyncConformanceChange,
  SyncConformancePullFault,
  SyncConformancePullPage,
  SyncConformancePushFailure,
  SyncConformanceRejection,
  SyncConformanceRow,
} from '../conformance.js';
import { SyncNetworkError, SyncServerError } from '../error.js';
import { checkPassCursor, pagePassHorizon } from '../pull-pass.js';
import { validatePushOutcomeCoverage } from '../push-batch.js';
import {
  FakeAppVersion,
  type FakeRefusedRowDefect,
  type FakeRefusingDevice,
  type FakeRows,
  type FakeStoredRow,
  fakeRefusedRows,
  rowKey as key,
  StagedRows,
  UNIQUE_VALUE_TYPE,
  UNKNOWN_TYPE,
} from './conformance-fake-refused.js';
import { fakeSwap, type FakeSwapDefect } from './conformance-fake-swap.js';

/** A revision cursor plus the `horizonRevision` of the resync pass it belongs to. */
export interface FakeCursor {
  revision: number;
  horizonRevision: number | null;
}

export const ZERO_CURSOR: FakeCursor = { revision: 0, horizonRevision: null };

function revisionCursor(revision: number): FakeCursor {
  return { revision, horizonRevision: null };
}

export interface FakeClient extends FakeRefusingDevice {
  cursor: FakeCursor;
  outbox: SyncConformanceChange[];
  rejected: SyncConformanceRejection[];
  resetCount: number;
  resetSafe: boolean;
  rows: FakeRows;
}

export interface FakeServer {
  appliedChangeIds: Set<string>;
  nextPullFault: SyncConformancePullFault | null;
  nextPushFailure: SyncConformancePushFailure | null;
  omitOutcome: boolean;
  purgeHorizon: number;
  rejectNextZeroHorizon: number | null;
  revision: number;
  rows: FakeRows;
}

export interface FakePushRequest {
  changes: readonly SyncConformanceChange[];
}

interface FakePushOutcome {
  entityType: string;
  entityId: string;
  status: 'accepted' | 'rejected';
  reason?: string;
  serverRow?: FakeStoredRow;
}

export interface FakePushResponse {
  outcomes: readonly FakePushOutcome[];
}

export type FakePullResponse = SyncConformancePullPage<FakeStoredRow, FakeCursor>;

class FakeStaleCursorError extends Error {
  constructor(readonly horizon: number) {
    super('resync_required');
  }
}

function clone<T>(value: T): T {
  return structuredClone(value);
}

function createClient(): FakeClient {
  return {
    cursor: ZERO_CURSOR,
    outbox: [],
    rejected: [],
    resetCount: 0,
    resetSafe: true,
    rows: new Map(),
    app: new FakeAppVersion(),
    refused: new Map(),
  };
}

export function createServer(): FakeServer {
  return {
    appliedChangeIds: new Set(),
    nextPullFault: null,
    nextPushFailure: null,
    omitOutcome: false,
    purgeHorizon: 0,
    rejectNextZeroHorizon: null,
    revision: 0,
    rows: new Map(),
  };
}

function rowFromChange(change: SyncConformanceChange): SyncConformanceRow {
  return {
    entityType: change.entityType,
    entityId: change.entityId,
    value: change.value,
    logicalTime: change.logicalTime,
    deleted: change.operation === 'delete',
  };
}

export type FakeDefect =
  | FakeRefusedRowDefect
  | FakeSwapDefect
  | 'answer settles every edit of the row'
  | 'refusal replaces a newer edit'
  | 'old page replaces a newer row'
  | 'pending edit hides a newer row'
  | 'equal page replaces a pending edit'
  | 'refusal settles without the server row'
  | 'refusal applies only a newer revision'
  | 'refusal applies only a newer time'
  | 'recorded refusal blocks the reset';

function mergeServerRow(rows: FakeRows, remote: FakeStoredRow, pending: boolean): void {
  const local = rows.get(key(remote.row));
  if (local !== undefined) {
    const lead = remote.row.logicalTime - local.row.logicalTime;
    if (lead < 0 || (pending && lead === 0)) return;
  }
  rows.set(key(remote.row), clone(remote));
}

function skipsRefusedRow(
  local: FakeStoredRow | undefined,
  remote: FakeStoredRow,
  defects: ReadonlySet<FakeDefect>,
): boolean {
  if (defects.has('refusal settles without the server row')) return true;
  if (local === undefined) return false;
  const isNewerRevision = remote.revision > local.revision;
  const isNewerTime = remote.row.logicalTime > local.row.logicalTime;
  return (
    (defects.has('refusal applies only a newer revision') && !isNewerRevision) ||
    (defects.has('refusal applies only a newer time') && !isNewerTime)
  );
}

function applyRefusedRow(
  rows: FakeRows,
  remote: FakeStoredRow,
  pending: boolean,
  defects: ReadonlySet<FakeDefect>,
): void {
  if (skipsRefusedRow(rows.get(key(remote.row)), remote, defects)) return;
  if (defects.has('refusal replaces a newer edit')) rows.set(key(remote.row), clone(remote));
  else mergeServerRow(rows, remote, pending);
}

function applyPulledRow(
  client: FakeClient,
  rows: FakeRows,
  remote: FakeStoredRow,
  defects: ReadonlySet<FakeDefect>,
): void {
  const hasPending = client.outbox.some((pending) => key(pending) === key(remote.row));
  if (defects.has('old page replaces a newer row') && !hasPending) {
    rows.set(key(remote.row), clone(remote));
  } else if (!defects.has('pending edit hides a newer row') || !hasPending) {
    const isGuarded = hasPending && !defects.has('equal page replaces a pending edit');
    mergeServerRow(rows, remote, isGuarded);
  }
}

function dependencyOrder(changes: readonly SyncConformanceChange[]): SyncConformanceChange[] {
  const remaining = [...changes];
  const ordered: SyncConformanceChange[] = [];
  const available = new Set<string>();
  while (remaining.length > 0) {
    const index = remaining.findIndex(
      (candidate) => candidate.dependsOn === undefined || available.has(key(candidate.dependsOn)),
    );
    const next = remaining.splice(index < 0 ? 0 : index, 1)[0];
    if (next === undefined) throw new Error('Expected a pending change');
    ordered.push(next);
    available.add(key(next));
  }
  return ordered;
}

function applyServerChange(server: FakeServer, change: SyncConformanceChange): FakePushOutcome {
  if (server.appliedChangeIds.has(change.changeId)) {
    return { entityType: change.entityType, entityId: change.entityId, status: 'accepted' };
  }
  const existing = server.rows.get(key(change));
  if (existing && change.logicalTime <= existing.row.logicalTime) {
    return {
      entityType: change.entityType,
      entityId: change.entityId,
      status: 'rejected',
      reason: 'superseded',
      serverRow: clone(existing),
    };
  }
  if (change.dependsOn !== undefined && !server.rows.has(key(change.dependsOn))) {
    return {
      entityType: change.entityType,
      entityId: change.entityId,
      status: 'rejected',
      reason: 'missing_reference',
    };
  }
  server.revision += 1;
  server.appliedChangeIds.add(change.changeId);
  server.rows.set(key(change), { row: rowFromChange(change), revision: server.revision });
  return { entityType: change.entityType, entityId: change.entityId, status: 'accepted' };
}

export type FakeAdapter = SyncConformanceAdapter<
  FakeClient,
  FakeServer,
  SyncConformanceChange,
  FakePushRequest,
  FakePushResponse,
  FakePullResponse,
  FakeStoredRow,
  FakeCursor
>;

const fakeOutbox = (blindChangeIds: Set<string>): FakeAdapter['outbox'] => ({
  enqueue(client, change) {
    const known = client.rows.get(key(change));
    if (known === undefined) blindChangeIds.add(change.changeId);
    client.outbox.push(clone(change));
    client.rows.set(key(change), { row: rowFromChange(change), revision: known?.revision ?? 0 });
  },
  listPending: (client) => clone(client.outbox),
  pendingId: (pending) => pending.changeId,
  listRejected: (client) => clone(client.rejected),
});

const fakeLocal = (defects: ReadonlySet<FakeDefect>): FakeAdapter['local'] => ({
  readCursor: (client) => client.cursor,
  applyPullPage(client, page, options) {
    const staged = new StagedRows(client, client.app, defects);
    const merge = (rows: FakeRows, remote: FakeStoredRow): void => {
      applyPulledRow(client, rows, remote, defects);
    };
    let applied = 0;
    for (const remote of page.changes) {
      staged.take(remote, (rows) => {
        merge(rows, remote);
      });
      applied += 1;
      if (applied !== options?.failAfterChanges) continue;
      if (!defects.has('storage failure counts as a refusal')) {
        throw new Error('injected local transaction failure');
      }
      staged.keep(remote);
    }
    if (!page.hasMore) staged.retry(merge);
    client.rows = staged.rows;
    client.refused = staged.refused;
    client.cursor = page.nextCursor;
  },
  snapshot: (client) => clone([...client.rows.values()].map(({ row }) => row)),
  readPendingState: (client) => ({
    pending: client.outbox.length > 0,
    pendingCount: client.outbox.length,
  }),
  applySubmittedBatchOutcome(client, outcome) {
    const acknowledged = new Set(outcome.acknowledged.map(({ changeId }) => changeId));
    const answered = new Set(outcome.acknowledged.map(key));
    const outbox = client.outbox.filter((pending) =>
      defects.has('answer settles every edit of the row')
        ? !answered.has(key(pending))
        : !acknowledged.has(pending.changeId),
    );
    const rejected = [...client.rejected, ...clone(outcome.rejected)];
    const staged = new StagedRows(client, client.app, defects);
    for (const remote of outcome.rejectedRows ?? []) {
      const hasPending = outbox.some((pending) => key(pending) === key(remote.row));
      staged.take(remote, (rows) => {
        applyRefusedRow(rows, remote, hasPending, defects);
      });
    }
    client.outbox = outbox;
    client.rejected = rejected;
    client.rows = staged.rows;
    client.refused = staged.refused;
  },
});

export const fakeWire: FakeAdapter['wire'] = {
  encodePush: (pending) => ({ changes: dependencyOrder(pending) }),
  decodePush(response, submitted) {
    validatePushOutcomeCoverage(submitted, response.outcomes, {
      submittedKey: key,
      outcomeKey: key,
    });
    return {
      acknowledged: submitted,
      rejected: response.outcomes
        .filter((outcome) => outcome.status === 'rejected')
        .map((outcome) => ({
          entityType: outcome.entityType,
          entityId: outcome.entityId,
          reason: outcome.reason ?? 'rejected',
        })),
      rejectedRows: response.outcomes.flatMap((outcome) =>
        outcome.status === 'rejected' && outcome.serverRow !== undefined
          ? [clone(outcome.serverRow)]
          : [],
      ),
    };
  },
  decodePull: (response) => clone(response),
  compareCursors: (left, right) => left.revision - right.revision,
};

export const fakeServer = (
  checksRevisions: boolean,
  blindChangeIds: ReadonlySet<string>,
): FakeAdapter['server'] => ({
  acceptPush(server, request) {
    const failure = server.nextPushFailure;
    server.nextPushFailure = null;
    if (failure === 'network') throw new SyncNetworkError('offline');
    if (failure === 'server') throw new SyncServerError('unavailable', true);
    const outcomes = request.changes.map((change): FakePushOutcome => {
      const { changeId, entityType, entityId } = change;
      const isBlind = blindChangeIds.has(changeId) && !server.appliedChangeIds.has(changeId);
      return checksRevisions && isBlind && server.rows.has(key(change))
        ? { entityType, entityId, status: 'rejected', reason: 'revision_conflict' }
        : applyServerChange(server, change);
    });
    if (server.omitOutcome) {
      server.omitOutcome = false;
      outcomes.pop();
    }
    return Promise.resolve({ outcomes: clone(outcomes) });
  },
  servePull(server, cursor, pageSize) {
    if (cursor.revision === 0 && server.rejectNextZeroHorizon !== null) {
      const horizon = server.rejectNextZeroHorizon;
      server.rejectNextZeroHorizon = null;
      throw new FakeStaleCursorError(horizon);
    }
    const verdict = checkPassCursor(cursor.revision, server.purgeHorizon, cursor.horizonRevision);
    if (verdict !== 'accept') throw new FakeStaleCursorError(server.purgeHorizon);
    const fault = server.nextPullFault;
    server.nextPullFault = null;
    if (fault === 'stall') {
      return Promise.resolve({ changes: [], nextCursor: cursor, hasMore: true });
    }
    if (fault === 'regress') {
      return Promise.resolve({
        changes: [],
        nextCursor: revisionCursor(cursor.revision - 1),
        hasMore: false,
      });
    }
    const available = [...server.rows.values()]
      .filter(({ revision }) => revision > cursor.revision)
      .sort((left, right) => left.revision - right.revision);
    const selected = available.slice(0, pageSize);
    const hasMore = available.length > selected.length;
    const next = hasMore ? (selected.at(-1)?.revision ?? cursor.revision) : server.revision;
    return Promise.resolve({
      changes: clone(selected),
      nextCursor: {
        revision: next,
        horizonRevision: pagePassHorizon(next, server.purgeHorizon),
      },
      hasMore,
    });
  },
  seed(server, change) {
    const outcome = applyServerChange(server, change);
    if (outcome.status === 'rejected') throw new Error(outcome.reason);
  },
  snapshot: (server) => clone([...server.rows.values()].map(({ row }) => row)),
  failNextPush(server, failure) {
    server.nextPushFailure = failure;
  },
  omitNextPushOutcome(server) {
    server.omitOutcome = true;
  },
  faultNextPull(server, fault) {
    server.nextPullFault = fault;
  },
});

export const fakeFullResync = (
  defects: ReadonlySet<FakeDefect>,
): NonNullable<FakeAdapter['fullResync']> => ({
  zeroCursor: ZERO_CURSOR,
  decodeStaleCursor(error) {
    return error instanceof FakeStaleCursorError
      ? { code: 'resync_required', horizon: revisionCursor(error.horizon) }
      : null;
  },
  isResetSafe: (client) =>
    client.resetSafe &&
    !(defects.has('recorded refusal blocks the reset') && client.rejected.length > 0),
  setResetSafe(client, safe) {
    client.resetSafe = safe;
  },
  reset(client, _stale, options) {
    client.resetCount += 1;
    const preserved = new Set([
      ...client.outbox.map((pending) => key(pending)),
      ...client.rejected.map((rejected) => key(rejected)),
    ]);
    const rows = new Map([...client.rows].map(([rowKey, row]) => [rowKey, clone(row)]));
    let removed = 0;
    for (const rowKey of rows.keys()) {
      if (preserved.has(rowKey)) continue;
      rows.delete(rowKey);
      removed += 1;
      if (removed === options?.failAfterRows) {
        throw new Error('injected full-resync reset failure');
      }
    }
    client.rows = rows;
    if (!defects.has('reset leaves the refused rows')) client.refused = new Map();
    client.cursor = ZERO_CURSOR;
  },
  readResetCount: (client) => client.resetCount,
  swap: fakeSwap(defects, (client, rows, remote) => {
    applyPulledRow(client, rows, remote, defects);
  }),
  purgeTombstones(server, rows) {
    for (const row of rows) {
      server.revision += 1;
      server.rows.delete(key(row));
      server.purgeHorizon = Math.max(server.purgeHorizon, server.revision);
    }
    return revisionCursor(server.purgeHorizon);
  },
  rejectNextZeroCursor(server, horizon) {
    server.rejectNextZeroHorizon = horizon.revision;
  },
});

/** A server that `checksRevisions` refuses a change to a row the client had not read. */
export function adapterWith(
  defects: ReadonlySet<FakeDefect> = new Set(),
  checksRevisions = false,
): FakeAdapter {
  const blindChangeIds = new Set<string>();
  return {
    createScenario: () => ({ clients: [createClient(), createClient()], server: createServer() }),
    outbox: fakeOutbox(blindChangeIds),
    local: fakeLocal(defects),
    wire: fakeWire,
    server: fakeServer(checksRevisions, blindChangeIds),
    refusedRows: {
      ...fakeRefusedRows,
      unknownType: UNKNOWN_TYPE,
      uniqueValueType: UNIQUE_VALUE_TYPE,
    },
    fullResync: fakeFullResync(defects),
  };
}
