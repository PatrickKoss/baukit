import { describe, expect, it } from 'vitest';
import { createSyncConformanceTests } from '@baukit/sync-client/conformance';

import {
  type SyncConformanceAdapter,
  type SyncConformanceChange,
  type SyncConformancePullFault,
  type SyncConformancePullPage,
  type SyncConformancePushFailure,
  type SyncConformanceRejection,
  type SyncConformanceRow,
} from './conformance.js';
import { SyncNetworkError, SyncServerError } from './error.js';
import { checkPassCursor, pagePassHorizon } from './pull-pass.js';
import { validatePushOutcomeCoverage } from './push-batch.js';

/** A revision cursor plus the `horizonRevision` of the resync pass it belongs to. */
interface FakeCursor {
  revision: number;
  horizonRevision: number | null;
}

const ZERO_CURSOR: FakeCursor = { revision: 0, horizonRevision: null };

function revisionCursor(revision: number): FakeCursor {
  return { revision, horizonRevision: null };
}

interface FakeClient {
  cursor: FakeCursor;
  outbox: SyncConformanceChange[];
  rejected: SyncConformanceRejection[];
  resetCount: number;
  resetSafe: boolean;
  rows: Map<string, SyncConformanceRow>;
}

interface FakeServerRow {
  row: SyncConformanceRow;
  revision: number;
}

interface FakeServer {
  appliedChangeIds: Set<string>;
  nextPullFault: SyncConformancePullFault | null;
  nextPushFailure: SyncConformancePushFailure | null;
  omitOutcome: boolean;
  purgeHorizon: number;
  rejectNextZeroHorizon: number | null;
  revision: number;
  rows: Map<string, FakeServerRow>;
}

interface FakePushRequest {
  changes: readonly SyncConformanceChange[];
}

interface FakePushOutcome {
  entityType: string;
  entityId: string;
  status: 'accepted' | 'rejected';
  reason?: string;
  serverRow?: SyncConformanceRow;
}

interface FakePushResponse {
  outcomes: readonly FakePushOutcome[];
}

type FakePullResponse = SyncConformancePullPage<SyncConformanceRow, FakeCursor>;

class FakeStaleCursorError extends Error {
  constructor(readonly horizon: number) {
    super('resync_required');
  }
}

function key(value: { entityType: string; entityId: string }): string {
  return `${value.entityType}:${value.entityId}`;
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
  };
}

function createServer(): FakeServer {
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

function applyLocalChange(rows: Map<string, SyncConformanceRow>, row: SyncConformanceRow): void {
  const existing = rows.get(key(row));
  if (!existing || row.logicalTime >= existing.logicalTime) {
    rows.set(key(row), clone(row));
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
      serverRow: clone(existing.row),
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

const adapter: SyncConformanceAdapter<
  FakeClient,
  FakeServer,
  SyncConformanceChange,
  FakePushRequest,
  FakePushResponse,
  FakePullResponse,
  SyncConformanceRow,
  FakeCursor
> = {
  createScenario: () => ({ clients: [createClient(), createClient()], server: createServer() }),
  outbox: {
    enqueue(client, change) {
      client.outbox.push(clone(change));
      applyLocalChange(client.rows, rowFromChange(change));
    },
    listPending: (client) => clone(client.outbox),
    pendingId: (pending) => pending.changeId,
    listRejected: (client) => clone(client.rejected),
  },
  local: {
    readCursor: (client) => client.cursor,
    applyPullPage(client, page, options) {
      const staged = new Map([...client.rows].map(([rowKey, row]) => [rowKey, clone(row)]));
      let applied = 0;
      for (const row of page.changes) {
        const hasPending = client.outbox.some(
          (pending) => pending.entityType === row.entityType && pending.entityId === row.entityId,
        );
        if (!hasPending) applyLocalChange(staged, row);
        applied += 1;
        if (applied === options?.failAfterChanges) {
          throw new Error('injected local transaction failure');
        }
      }
      client.rows = staged;
      client.cursor = page.nextCursor;
    },
    snapshot: (client) => clone([...client.rows.values()]),
    readPendingState: (client) => ({
      pending: client.outbox.length > 0,
      pendingCount: client.outbox.length,
    }),
    applySubmittedBatchOutcome(client, outcome) {
      const acknowledged = new Set(outcome.acknowledged.map(({ changeId }) => changeId));
      const outbox = client.outbox.filter(({ changeId }) => !acknowledged.has(changeId));
      const rejected = [...client.rejected, ...clone(outcome.rejected)];
      const rows = new Map([...client.rows].map(([rowKey, row]) => [rowKey, clone(row)]));
      for (const row of outcome.rejectedRows ?? []) {
        const hasPending = outbox.some(
          (pending) => pending.entityType === row.entityType && pending.entityId === row.entityId,
        );
        if (!hasPending) applyLocalChange(rows, row);
      }
      client.outbox = outbox;
      client.rejected = rejected;
      client.rows = rows;
    },
  },
  wire: {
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
  },
  server: {
    acceptPush(server, request) {
      const failure = server.nextPushFailure;
      server.nextPushFailure = null;
      if (failure === 'network') throw new SyncNetworkError('offline');
      if (failure === 'server') throw new SyncServerError('unavailable', true);
      const outcomes = request.changes.map((change) => applyServerChange(server, change));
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
        changes: clone(selected.map(({ row }) => row)),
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
  },
  fullResync: {
    zeroCursor: ZERO_CURSOR,
    decodeStaleCursor(error) {
      return error instanceof FakeStaleCursorError
        ? { code: 'resync_required', horizon: revisionCursor(error.horizon) }
        : null;
    },
    isResetSafe: (client) => client.resetSafe,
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
      client.cursor = ZERO_CURSOR;
    },
    readResetCount: (client) => client.resetCount,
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
  },
};

describe('sync conformance harness', () => {
  for (const testCase of createSyncConformanceTests(adapter)) {
    it(testCase.name, () => testCase.run());
  }

  it('keeps the full-resync callbacks optional for existing adapters', async () => {
    const existingAdapter = { ...adapter };
    delete existingAdapter.fullResync;
    const existingCases = createSyncConformanceTests(existingAdapter);

    expect(existingCases).toHaveLength(14);
    for (const testCase of existingCases) await testCase.run();
  });
});
