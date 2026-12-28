import type {
  SyncConformanceChange,
  SyncConformanceEntityRef,
  SyncConformanceTestCase,
} from './conformance.js';
import type { SyncConformanceKit, SyncConformanceTypes } from './conformance-kit.js';
import {
  assert,
  change,
  childChange,
  parentChange,
  sameRows,
  tombstone,
} from './conformance-support.js';

export function convergenceCases<T extends SyncConformanceTypes>(
  kit: SyncConformanceKit<T>,
): SyncConformanceTestCase[] {
  const { adapter, inScenario, assertPendingState, push, pullAll } = kit;
  return [
    ...lateAnswerCases(kit),
    ...refusedEditCases(kit),
    equalTimeCase(kit),
    {
      name: 'pushes referenced records before dependent records',
      run: () =>
        inScenario(async ({ clientA, server }) => {
          await adapter.outbox.enqueue(clientA, childChange);
          await adapter.outbox.enqueue(clientA, parentChange);
          await push(clientA, server);
          await assertPendingState(clientA, 0);
          const rows = await adapter.server.snapshot(server);
          assert(
            rows.some((row) => row.entityType === 'container' && row.entityId === 'parent'),
            'referenced record did not reach the server',
          );
          assert(
            rows.some((row) => row.entityType === 'item' && row.entityId === 'child'),
            'dependent record was rejected because push order was unsafe',
          );
        }),
    },
    {
      name: 'two clients converge after alternating sync, including a tombstone',
      run: () =>
        inScenario(async ({ clientA, clientB, server }) => {
          await adapter.outbox.enqueue(clientA, change('change-a', 'alpha', 10, 'from A'));
          await adapter.outbox.enqueue(clientB, change('change-b', 'beta', 20, 'from B'));
          await push(clientA, server);
          await pullAll(clientB, server);
          await push(clientB, server);
          await pullAll(clientA, server);
          await adapter.outbox.enqueue(clientB, tombstone('change-delete', 'alpha', 30));
          await push(clientB, server);
          await pullAll(clientA, server);
          await pullAll(clientB, server);

          const rowsA = await adapter.local.snapshot(clientA);
          const rowsB = await adapter.local.snapshot(clientB);
          const serverRows = await adapter.server.snapshot(server);
          assert(sameRows(rowsA, rowsB), 'clients did not converge to the same state');
          assert(sameRows(rowsA, serverRows), 'clients did not converge to server state');
          const deleted = rowsA.find(
            (row) => row.entityType === 'record' && row.entityId === 'alpha',
          );
          assert(deleted?.deleted === true, 'tombstone did not converge');
          await assertPendingState(clientA, 0);
          await assertPendingState(clientB, 0);
        }),
    },
  ];
}

function lateAnswerCases<T extends SyncConformanceTypes>(
  kit: SyncConformanceKit<T>,
): SyncConformanceTestCase[] {
  const { adapter, inScenario, fetchPage, submit, push, pullAll } = kit;
  return [
    {
      name: 'a page pulled before an accepted push does not bring the old row back',
      run: () =>
        inScenario(async ({ clientA, server }) => {
          await adapter.server.seed(server, change('seed-old-page', 'old-page', 10, 'server'));
          const page = await fetchPage(clientA, server);
          await adapter.local.applyPullPage(clientA, page);
          await adapter.outbox.enqueue(clientA, change('change-old-page', 'old-page', 20, 'local'));
          await push(clientA, server);

          await adapter.local.applyPullPage(clientA, page);

          const visible = (await adapter.local.snapshot(clientA)).find(
            (row) => row.entityType === 'record' && row.entityId === 'old-page',
          );
          assert(visible?.value === 'local', 'an old page replaced an edit the server accepted');
          await pullAll(clientA, server);
          assert(
            sameRows(await adapter.local.snapshot(clientA), await adapter.server.snapshot(server)),
            'the client did not converge after an old page',
          );
        }),
    },
    {
      name: 'a newer server row arrives when the answer to a push was lost',
      run: () =>
        inScenario(async ({ clientA, server }) => {
          await adapter.outbox.enqueue(clientA, change('change-lost', 'lost-answer', 10, 'local'));
          await submit(clientA, server);
          await adapter.server.seed(server, change('seed-lost', 'lost-answer', 20, 'server'));
          await pullAll(clientA, server);
          await push(clientA, server);
          await pullAll(clientA, server);
          assert(
            sameRows(await adapter.local.snapshot(clientA), await adapter.server.snapshot(server)),
            'the client kept its edit although the server has a newer row',
          );
        }),
    },
  ];
}

function refusedEditCases<T extends SyncConformanceTypes>(
  kit: SyncConformanceKit<T>,
): SyncConformanceTestCase[] {
  const { adapter, inScenario, assertPendingState, push, pullAll } = kit;
  const seeded = change('seed-refused', 'refused', 20, 'server');

  const refusedEdit = (
    name: string,
    edit: SyncConformanceChange,
    otherWrite?: SyncConformanceChange,
  ): SyncConformanceTestCase => ({
    name,
    run: () =>
      inScenario(async ({ clientA, clientB, server }) => {
        await adapter.server.seed(server, seeded);
        await pullAll(clientA, server);
        await adapter.outbox.enqueue(clientA, edit);
        if (otherWrite !== undefined) {
          await pullAll(clientB, server);
          await adapter.outbox.enqueue(clientB, otherWrite);
          await push(clientB, server);
          await pullAll(clientA, server);
        }

        await push(clientA, server);
        await assertPendingState(clientA, 0);
        await pullAll(clientA, server);

        assert(
          sameRows(await adapter.local.snapshot(clientA), await adapter.server.snapshot(server)),
          'the client settled a refused edit without taking the row of the server',
        );
      }),
  });

  return [
    refusedEdit(
      'a refused edit from a clock behind the pulled row gives way to that row',
      change('change-refused', 'refused', 10, 'local'),
    ),
    refusedEdit(
      'a refused deletion from a clock behind the pulled row brings that row back',
      tombstone('change-refused', 'refused', 10),
    ),
    refusedEdit(
      'a refused edit gives way to a newer row pulled before the push',
      change('change-refused', 'refused', 30, 'local'),
      change('change-newer', 'refused', 40, 'other device'),
    ),
    refusedEdit(
      'a refused edit gives way to a tombstone pulled before the push',
      change('change-refused', 'refused', 30, 'local'),
      tombstone('change-newer', 'refused', 40),
    ),
    refusedEdit(
      'a refused edit takes the server row at the revision the client already has',
      change('change-refused', 'refused', seeded.logicalTime, 'local'),
    ),
  ];
}

function equalTimeCase<T extends SyncConformanceTypes>(
  kit: SyncConformanceKit<T>,
): SyncConformanceTestCase {
  const { adapter, inScenario, assertPendingState, push, pullAll } = kit;
  const sameTime = 20;
  const isTested = ({ entityType, entityId }: SyncConformanceEntityRef): boolean =>
    entityType === 'record' && entityId === 'same-time';

  return {
    name: 'an edit and a pulled row with the same time end as one row on both devices',
    run: () =>
      inScenario(async ({ clientA, clientB, server }) => {
        await adapter.server.seed(server, change('seed-same-time', 'same-time', 10, 'server'));
        await pullAll(clientA, server);
        await pullAll(clientB, server);
        await adapter.outbox.enqueue(clientA, change('change-a', 'same-time', sameTime, 'from A'));
        await adapter.outbox.enqueue(clientB, change('change-b', 'same-time', sameTime, 'from B'));
        await push(clientB, server);

        await pullAll(clientA, server);
        const shown = (await adapter.local.snapshot(clientA)).find(isTested);
        assert(
          shown?.value === 'from A',
          'a pulled row with the same time replaced an edit that was not sent yet',
        );
        await assertPendingState(clientA, 1);

        await push(clientA, server);
        await assertPendingState(clientA, 0);
        const serverRow = (await adapter.server.snapshot(server)).find(isTested);
        if (serverRow?.value === 'from A') {
          assert(
            serverRow.logicalTime > sameTime,
            'the server took an edit that is not newer than its row',
          );
        } else {
          const rejected = await adapter.outbox.listRejected(clientA);
          assert(rejected.some(isTested), 'the client did not record the refusal of its edit');
        }

        await pullAll(clientA, server);
        await pullAll(clientB, server);
        const serverRows = await adapter.server.snapshot(server);
        for (const client of [clientA, clientB]) {
          assert(
            sameRows(await adapter.local.snapshot(client), serverRows),
            'the clients show different rows after two edits with the same time',
          );
        }
      }),
  };
}
