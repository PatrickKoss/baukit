import type {
  SyncConformanceChange,
  SyncConformanceEntityRef,
  SyncConformanceFullResyncCallbacks,
  SyncConformanceRefusedRowCallbacks,
  SyncConformanceTestCase,
} from './conformance.js';
import type { SyncConformanceKit, SyncConformanceTypes } from './conformance-kit.js';
import {
  assert,
  change,
  childChange,
  expectFailure,
  parentChange,
  sameRows,
  tombstone,
} from './conformance-support.js';

class RefusedRowCases<T extends SyncConformanceTypes> {
  public constructor(
    private readonly kit: SyncConformanceKit<T>,
    private readonly refused: SyncConformanceRefusedRowCallbacks<T['client']>,
  ) {}

  public readonly refusedRow = (): Promise<void> =>
    this.kit.inScenario(async ({ clientA, server }) => {
      const row = change('change-refused', 'refused', 10, 'refused');
      await this.refused.refuse(clientA, row);
      await this.seed(server, [
        row,
        change('change-after-1', 'after-1', 11, 'after 1'),
        change('change-after-2', 'after-2', 12, 'after 2'),
      ]);
      await this.kit.pullAll(clientA, server);
      await this.assertShown(clientA, 'after-1', 'after 1');
      await this.assertShown(clientA, 'after-2', 'after 2');
      await this.assertRefused(clientA, [row]);
      await this.kit.assertPendingState(clientA, 0);
      const next = await this.kit.fetchPage(clientA, server);
      assert(next.changes.length === 0, 'the cursor did not move past a refused row');
      await this.updateAndPull(clientA, server);
      await this.assertConverged(clientA, server);
    });

  public readonly unknownType = (): Promise<void> =>
    this.kit.inScenario(async ({ clientA, server }) => {
      const row = {
        ...change('change-unknown', 'unknown', 10, 'unknown'),
        entityType: this.refused.unknownType,
      };
      await this.seed(server, [row, change('change-known', 'known', 11, 'known')]);
      await this.kit.pullAll(clientA, server);
      await this.assertShown(clientA, 'known', 'known');
      await this.assertRefused(clientA, [row]);
      await this.updateAndPull(clientA, server);
      await this.assertConverged(clientA, server);
    });

  public readonly childBeforeParent = (): Promise<void> =>
    this.kit.inScenario(async ({ clientA, server }) => {
      await this.seed(server, [parentChange, childChange, laterParent]);
      await this.kit.pullAll(clientA, server);
      await this.assertConverged(clientA, server);
    });

  public readonly parentOnLaterPage = (): Promise<void> =>
    this.kit.inScenario(async ({ clientA, server }) => {
      const sibling = { ...childChange, changeId: 'change-sibling', entityId: 'sibling' };
      await this.seed(server, [parentChange, childChange, sibling, laterParent]);
      const hasMore = await this.kit.pullPage(clientA, server);
      assert(hasMore, 'the parent arrived on the page of its children');
      await this.kit.pullAll(clientA, server);
      await this.assertConverged(clientA, server);
    });

  public readonly newerRevision = (): Promise<void> =>
    this.kit.inScenario(async ({ clientA, server }) => {
      const older = change('change-older', 'replaced', 10, 'older');
      await this.refused.refuse(clientA, older);
      await this.seed(server, [older]);
      await this.kit.pullAll(clientA, server);
      await this.assertRefused(clientA, [older]);
      await this.seed(server, [change('change-newer', 'replaced', 20, 'newer')]);
      await this.kit.pullAll(clientA, server);
      await this.assertConverged(clientA, server);
      await this.updateAndPull(clientA, server);
      await this.assertConverged(clientA, server);
    });

  public readonly newerEdit = (): Promise<void> =>
    this.kit.inScenario(async ({ clientA, server }) => {
      const kept = change('change-kept', 'edited', 10, 'kept');
      await this.refused.refuse(clientA, kept);
      await this.seed(server, [kept]);
      await this.kit.pullAll(clientA, server);
      const edit = change('change-edit', 'edited', 20, 'edit');
      await this.kit.adapter.outbox.enqueue(clientA, edit);
      await this.kit.assertPendingState(clientA, 1);
      await this.updateAndPull(clientA, server);
      await this.assertShown(clientA, 'edited', 'edit');
      await this.kit.assertPendingState(clientA, 1);
    });

  public readonly refusedAnswer = (): Promise<void> =>
    this.kit.inScenario(async ({ clientA, server }) => {
      await this.seed(server, [change('change-first', 'answered', 10, 'first')]);
      await this.kit.pullAll(clientA, server);
      const newer = change('change-other', 'answered', 20, 'other');
      await this.refused.refuse(clientA, newer);
      await this.seed(server, [newer]);
      await this.kit.adapter.outbox.enqueue(
        clientA,
        change('change-behind', 'answered', 15, 'behind'),
      );
      await this.kit.push(clientA, server);
      await this.kit.assertPendingState(clientA, 0);
      await this.kit.pullAll(clientA, server);
      await this.assertRefused(clientA, [newer]);
      await this.updateAndPull(clientA, server);
      await this.assertConverged(clientA, server);
    });

  public readonly storageFailure = (): Promise<void> =>
    this.kit.inScenario(async ({ clientA, server }) => {
      const row = change('change-refused', 'refused', 10, 'refused');
      const { local, wire } = this.kit.adapter;
      await this.refused.refuse(clientA, row);
      await this.seed(server, [row, change('change-stored', 'stored', 11, 'stored')]);
      const before = await local.readCursor(clientA);
      await expectFailure(
        () => this.kit.pullPage(clientA, server, { failAfterChanges: 2 }).then(() => undefined),
        'a storage failure did not stop the pull',
      );
      const after = await local.readCursor(clientA);
      assert(
        wire.compareCursors(before, after) === 0,
        'the cursor moved with a failed transaction',
      );
      await this.assertRefused(clientA, []);
      await this.kit.pullAll(clientA, server);
      await this.assertRefused(clientA, [row]);
      await this.assertShown(clientA, 'stored', 'stored');
    });

  public readonly swapOnOnePage = (type: string): Promise<void> =>
    this.swap(type, [unique(type, 'left', 30, 'two'), unique(type, 'right', 31, 'one')]);

  public readonly swapOverPages = (type: string): Promise<void> =>
    this.swap(type, [
      unique(type, 'left', 30, 'two'),
      change('change-between', 'between', 31, 'between'),
      unique(type, 'right', 32, 'one'),
    ]);

  public readonly resyncClears = (
    fullResync: SyncConformanceFullResyncCallbacks<T['client'], T['server'], T['cursor']>,
  ): Promise<void> =>
    this.kit.inScenario(async ({ clientA, server }) => {
      const deleted = change('change-deleted', 'deleted', 10, 'deleted');
      await this.refused.refuse(clientA, deleted);
      await this.seed(server, [deleted]);
      await this.kit.pullAll(clientA, server);
      await this.assertRefused(clientA, [deleted]);
      await this.seed(server, [tombstone('change-tombstone', 'deleted', 11)]);
      await fullResync.purgeTombstones(server, [deleted]);
      const outcome = await this.kit.recoverFromStaleCursor(clientA, server, fullResync);
      assert(outcome === 'completed', 'the full resync was deferred');
      await this.updateAndPull(clientA, server);
      await this.assertConverged(clientA, server);
    });

  private async swap(type: string, moved: readonly SyncConformanceChange[]): Promise<void> {
    await this.kit.inScenario(async ({ clientA, server }) => {
      await this.seed(server, [unique(type, 'left', 10, 'one'), unique(type, 'right', 11, 'two')]);
      await this.kit.pullAll(clientA, server);
      await this.seed(server, moved);
      await this.kit.pullAll(clientA, server);
      await this.assertConverged(clientA, server);
    });
  }

  private async seed(
    server: T['server'],
    changes: readonly SyncConformanceChange[],
  ): Promise<void> {
    for (const seeded of changes) await this.kit.adapter.server.seed(server, seeded);
  }

  private async updateAndPull(client: T['client'], server: T['server']): Promise<void> {
    await this.refused.updateApp(client);
    await this.kit.pullAll(client, server);
  }

  private async assertShown(client: T['client'], entityId: string, value: string): Promise<void> {
    const rows = await this.kit.adapter.local.snapshot(client);
    const shown = rows.find((row) => row.entityId === entityId);
    assert(shown?.value === value, `the device does not show the row ${entityId}`);
  }

  private async assertRefused(
    client: T['client'],
    expected: readonly SyncConformanceEntityRef[],
  ): Promise<void> {
    const kept = (await this.refused.list(client)).map(rowKey).sort();
    assert(
      JSON.stringify(kept) === JSON.stringify(expected.map(rowKey).sort()),
      `expected ${String(expected.length)} refused rows, the device keeps ${String(kept.length)}`,
    );
  }

  private async assertConverged(client: T['client'], server: T['server']): Promise<void> {
    await this.assertRefused(client, []);
    const { local, server: remote } = this.kit.adapter;
    assert(
      sameRows(await local.snapshot(client), await remote.snapshot(server)),
      'the device does not show the rows of the server',
    );
  }
}

const laterParent: SyncConformanceChange = {
  ...parentChange,
  changeId: 'change-parent-later',
  value: 'later parent value',
  logicalTime: 12,
};

function unique(
  entityType: string,
  entityId: string,
  logicalTime: number,
  value: string,
): SyncConformanceChange {
  const changeId = `change-${entityId}-${String(logicalTime)}`;
  return { ...change(changeId, entityId, logicalTime, value), entityType };
}

function rowKey({ entityType, entityId }: SyncConformanceEntityRef): string {
  return `${entityType}:${entityId}`;
}

/** Cases for rows that the app refuses, for example because the parent is missing. */
export function refusedRowConformanceCases<T extends SyncConformanceTypes>(
  kit: SyncConformanceKit<T>,
): SyncConformanceTestCase[] {
  const { refusedRows, fullResync } = kit.adapter;
  const cases = new RefusedRowCases(kit, refusedRows);
  const tests: SyncConformanceTestCase[] = [
    { name: 'a refused row is kept and the rows after it arrive', run: cases.refusedRow },
    { name: 'a row of an unknown type is kept until the app knows it', run: cases.unknownType },
    { name: 'a child that arrives before its parent is applied', run: cases.childBeforeParent },
    { name: 'a parent arrives on a later page than its children', run: cases.parentOnLaterPage },
    { name: 'a newer revision replaces a refused row', run: cases.newerRevision },
    { name: 'a refused row does not replace a newer local edit', run: cases.newerEdit },
    { name: 'the server row of a refused edit is kept when refused', run: cases.refusedAnswer },
    { name: 'a storage failure is not a refused row', run: cases.storageFailure },
  ];
  const { uniqueValueType } = refusedRows;
  if (uniqueValueType !== undefined) {
    tests.push(
      {
        name: 'two rows swap a unique value on one page',
        run: () => cases.swapOnOnePage(uniqueValueType),
      },
      {
        name: 'two rows swap a unique value over two pages',
        run: () => cases.swapOverPages(uniqueValueType),
      },
    );
  }
  if (fullResync !== undefined) {
    tests.push({
      name: 'a full resync clears the refused rows',
      run: () => cases.resyncClears(fullResync),
    });
  }
  return tests;
}
