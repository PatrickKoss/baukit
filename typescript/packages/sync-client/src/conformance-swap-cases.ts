import type {
  SyncConformanceChange,
  SyncConformanceFullResyncCallbacks,
  SyncConformanceTestCase,
} from './conformance.js';
import type { SyncConformanceKit, SyncConformanceTypes } from './conformance-kit.js';
import {
  assert,
  change,
  expectFailure,
  PAGE_SIZE,
  sameRows,
  tombstone,
} from './conformance-support.js';
import { validatePullPage } from './transport.js';

type FullResync<T extends SyncConformanceTypes> = SyncConformanceFullResyncCallbacks<
  T['client'],
  T['server'],
  T['cursor'],
  T['remoteChange']
>;

interface Download<T extends SyncConformanceTypes> {
  readonly changes: readonly T['remoteChange'][];
  readonly cursor: T['cursor'];
}

/** A swap reads all pages first and exchanges the rows of the device in one transaction. */
export function swapConformanceCases<T extends SyncConformanceTypes>(
  kit: SyncConformanceKit<T>,
  fullResync: FullResync<T>,
): SyncConformanceTestCase[] {
  if (fullResync.swap === undefined) return [];
  return [
    unsentChangesCase(kit, fullResync),
    refusedEditCase(kit, fullResync),
    firstLoadCase(kit, fullResync),
    interruptedSwapCase(kit, fullResync),
    refusedRowSwapCase(kit, fullResync),
  ];
}

async function download<T extends SyncConformanceTypes>(
  { adapter }: SyncConformanceKit<T>,
  server: T['server'],
  zeroCursor: T['cursor'],
): Promise<Download<T>> {
  const changes: T['remoteChange'][] = [];
  let cursor = zeroCursor;
  let hasMore = true;
  while (hasMore) {
    const response = await adapter.server.servePull(server, cursor, PAGE_SIZE);
    const page = await adapter.wire.decodePull(response);
    validatePullPage(cursor, page, (left, right) => adapter.wire.compareCursors(left, right));
    changes.push(...page.changes);
    cursor = page.nextCursor;
    hasMore = page.hasMore;
  }
  return { changes, cursor };
}

function unsentChangesCase<T extends SyncConformanceTypes>(
  kit: SyncConformanceKit<T>,
  fullResync: FullResync<T>,
): SyncConformanceTestCase {
  const { adapter, inScenario, assertPendingState, push, pullAll } = kit;
  return {
    name: 'a full resync swap exchanges the rows of the server and keeps unsent changes',
    run: () =>
      inScenario(async ({ clientA, server }) => {
        const purged = change('swap-purged', 'purged', 10, 'purged');
        await adapter.server.seed(server, purged);
        await adapter.server.seed(server, change('swap-same', 'same', 11, 'same'));
        await adapter.server.seed(server, change('swap-old', 'changed', 12, 'old'));
        await adapter.server.seed(server, change('swap-seed', 'edited', 13, 'server'));
        await adapter.server.seed(server, change('swap-newer', 'rejected', 50, 'server'));
        await pullAll(clientA, server);
        await adapter.outbox.enqueue(clientA, change('swap-late', 'rejected', 40, 'late'));
        await push(clientA, server);
        await adapter.server.seed(server, change('swap-new', 'changed', 20, 'new'));
        await fullResync.purgeTombstones(server, [purged]);
        const { changes, cursor } = await download(kit, server, fullResync.zeroCursor);

        await adapter.outbox.enqueue(clientA, change('swap-sent', 'sent', 29, 'sent'));
        await push(clientA, server);
        await adapter.outbox.enqueue(clientA, change('swap-edit', 'edited', 30, 'unsent'));
        await adapter.outbox.enqueue(clientA, change('swap-create', 'created', 31, 'unsent'));
        await fullResync.swap?.(clientA, changes, cursor);

        await assertPendingState(clientA, 2);
        assert(
          (await adapter.outbox.listRejected(clientA)).length === 1,
          'the swap removed an explicit rejection record',
        );
        assert(
          adapter.wire.compareCursors(await adapter.local.readCursor(clientA), cursor) === 0,
          'the swap did not store the cursor of the last page',
        );
        const values = new Map(
          (await adapter.local.snapshot(clientA)).map(({ entityId, value }) => [entityId, value]),
        );
        assert(!values.has('purged'), 'the swap kept a row that the server no longer has');
        assert(values.get('same') === 'same', 'the swap lost a row that did not change');
        assert(values.get('changed') === 'new', 'the swap did not take a changed row');
        assert(values.get('edited') === 'unsent', 'the swap replaced an unsent edit');
        assert(values.get('created') === 'unsent', 'the swap removed a row that was never sent');

        await push(clientA, server);
        await pullAll(clientA, server);
        await assertPendingState(clientA, 0);
        assert(
          sameRows(await adapter.local.snapshot(clientA), await adapter.server.snapshot(server)),
          'the client differs from the server after the swap and a pull',
        );
      }),
  };
}

function refusedEditCase<T extends SyncConformanceTypes>(
  kit: SyncConformanceKit<T>,
  fullResync: FullResync<T>,
): SyncConformanceTestCase {
  const { adapter, inScenario, assertPendingState, push, pullAll } = kit;
  return {
    name: 'a full resync swap takes a newer server row for a refused edit',
    run: () =>
      inScenario(async ({ clientA, server }) => {
        const purged = change('swap-gone', 'gone', 10, 'gone');
        await adapter.server.seed(server, purged);
        await adapter.server.seed(server, change('swap-winner', 'refused', 50, 'winner'));
        await pullAll(clientA, server);
        await adapter.outbox.enqueue(clientA, change('swap-behind', 'refused', 40, 'behind'));
        await push(clientA, server);
        await adapter.server.seed(server, change('swap-later', 'refused', 60, 'later'));
        await fullResync.purgeTombstones(server, [purged]);
        const { changes, cursor } = await download(kit, server, fullResync.zeroCursor);

        await fullResync.swap?.(clientA, changes, cursor);

        await assertPendingState(clientA, 0);
        assert(
          sameRows(await adapter.local.snapshot(clientA), await adapter.server.snapshot(server)),
          'the swap left a newer server row out because the client has a rejection record for it',
        );
      }),
  };
}

function firstLoadCase<T extends SyncConformanceTypes>(
  kit: SyncConformanceKit<T>,
  fullResync: FullResync<T>,
): SyncConformanceTestCase {
  const { adapter, inScenario, assertPendingState, push } = kit;
  return {
    name: 'a first load that swaps removes a pushed row that the server has purged',
    run: () =>
      inScenario(async ({ clientA, server }) => {
        await adapter.outbox.enqueue(clientA, change('first-push', 'pushed', 10, 'pushed'));
        await push(clientA, server);
        const deletion = tombstone('first-delete', 'pushed', 20);
        await adapter.server.seed(server, deletion);
        await fullResync.purgeTombstones(server, [deletion]);
        await adapter.server.seed(server, change('first-other', 'other', 30, 'other'));
        await adapter.outbox.enqueue(clientA, change('first-edit', 'edited', 40, 'unsent'));
        const { changes, cursor } = await download(kit, server, fullResync.zeroCursor);

        await fullResync.swap?.(clientA, changes, cursor);

        await assertPendingState(clientA, 1);
        await push(clientA, server);
        assert(
          sameRows(await adapter.local.snapshot(clientA), await adapter.server.snapshot(server)),
          'the client differs from the server after a first load that swaps',
        );
      }),
  };
}

function unknownRow<T extends SyncConformanceTypes>(
  { adapter }: SyncConformanceKit<T>,
  entityId: string,
  logicalTime: number,
): SyncConformanceChange {
  const { unknownType } = adapter.refusedRows;
  return {
    ...change(`swap-${entityId}`, entityId, logicalTime, 'unknown'),
    entityType: unknownType,
  };
}

async function keptIds<T extends SyncConformanceTypes>(
  { adapter }: SyncConformanceKit<T>,
  client: T['client'],
): Promise<string> {
  const kept = await adapter.refusedRows.list(client);
  return kept
    .map(({ entityId }) => entityId)
    .sort()
    .join();
}

function interruptedSwapCase<T extends SyncConformanceTypes>(
  kit: SyncConformanceKit<T>,
  fullResync: FullResync<T>,
): SyncConformanceTestCase {
  const { adapter, inScenario, assertPendingState, pullAll } = kit;
  return {
    name: 'a full resync swap that stops before its commit changes nothing',
    run: () =>
      inScenario(async ({ clientA, server }) => {
        const purged = change('stop-purged', 'purged', 10, 'purged');
        await adapter.server.seed(server, purged);
        await adapter.server.seed(server, unknownRow(kit, 'kept', 11));
        await pullAll(clientA, server);
        await adapter.outbox.enqueue(clientA, change('stop-edit', 'edited', 30, 'unsent'));
        await adapter.server.seed(server, change('stop-new', 'new', 20, 'new'));
        await adapter.server.seed(server, unknownRow(kit, 'later', 21));
        await fullResync.purgeTombstones(server, [purged]);
        const cursorBefore = await adapter.local.readCursor(clientA);
        const rowsBefore = await adapter.local.snapshot(clientA);
        const { changes, cursor } = await download(kit, server, fullResync.zeroCursor);

        await expectFailure(
          async () => fullResync.swap?.(clientA, changes, cursor, { failBeforeCommit: true }),
          'injected failure before the commit of the swap resolved successfully',
        );

        assert(
          adapter.wire.compareCursors(await adapter.local.readCursor(clientA), cursorBefore) === 0,
          'the failed swap changed the cursor',
        );
        assert(
          sameRows(await adapter.local.snapshot(clientA), rowsBefore),
          'the failed swap changed rows',
        );
        assert(
          (await keptIds(kit, clientA)) === 'kept',
          'the failed swap changed the refused rows',
        );
        await assertPendingState(clientA, 1);
      }),
  };
}

function refusedRowSwapCase<T extends SyncConformanceTypes>(
  kit: SyncConformanceKit<T>,
  fullResync: FullResync<T>,
): SyncConformanceTestCase {
  const { adapter, inScenario, pullAll } = kit;
  return {
    name: 'a full resync swap keeps only the refused rows that the server still has',
    run: () =>
      inScenario(async ({ clientA, server }) => {
        const purged = unknownRow(kit, 'purged', 10);
        await adapter.server.seed(server, purged);
        await pullAll(clientA, server);
        await adapter.server.seed(server, unknownRow(kit, 'refused', 11));
        await adapter.server.seed(server, change('swap-readable', 'readable', 12, 'readable'));
        await fullResync.purgeTombstones(server, [purged]);
        const { changes, cursor } = await download(kit, server, fullResync.zeroCursor);

        await fullResync.swap?.(clientA, changes, cursor);

        assert((await keptIds(kit, clientA)) === 'refused', 'the swap kept the wrong refused rows');
        const rows = await adapter.local.snapshot(clientA);
        assert(
          rows.length === 1 && rows[0]?.entityId === 'readable',
          'the swap did not apply exactly the rows that the app reads',
        );
      }),
  };
}
