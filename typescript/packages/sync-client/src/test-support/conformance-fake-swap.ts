import type { SyncConformanceSwapOptions } from '../conformance.js';
import type { FakeClient, FakeCursor, FakeDefect } from './conformance-fake.js';
import {
  type FakeRows,
  type FakeStoredRow,
  rowKey,
  StagedRows,
} from './conformance-fake-refused.js';

type Merge = (client: FakeClient, rows: FakeRows, remote: FakeStoredRow) => void;

export type FakeSwapDefect =
  | 'swap drops rows that were never sent'
  | 'swap commits before it is complete'
  | 'swap leaves the refused rows';

function keptRows(
  client: FakeClient,
  changes: readonly FakeStoredRow[],
  defects: ReadonlySet<FakeDefect>,
): FakeRows {
  const unsent = defects.has('swap drops rows that were never sent') ? [] : client.outbox;
  const kept = new Set([
    ...changes.map(({ row }) => rowKey(row)),
    ...unsent.map(rowKey),
    ...client.rejected.map(rowKey),
  ]);
  return new Map([...client.rows].filter(([key]) => kept.has(key)));
}

export const fakeSwap =
  (defects: ReadonlySet<FakeDefect>, merge: Merge) =>
  (
    client: FakeClient,
    changes: readonly FakeStoredRow[],
    cursor: FakeCursor,
    options?: SyncConformanceSwapOptions,
  ): void => {
    const rows = keptRows(client, changes, defects);
    if (defects.has('swap commits before it is complete')) client.rows = rows;
    const refused: FakeRows = defects.has('swap leaves the refused rows')
      ? client.refused
      : new Map<string, FakeStoredRow>();
    const staged = new StagedRows({ app: client.app, rows, refused }, client.app, defects);
    const apply = (target: FakeRows, remote: FakeStoredRow): void => {
      merge(client, target, remote);
    };
    for (const remote of changes) {
      staged.take(remote, (target) => {
        apply(target, remote);
      });
    }
    staged.retry(apply);
    if (options?.failBeforeCommit === true) throw new Error('injected swap failure');
    client.rows = staged.rows;
    client.refused = staged.refused;
    client.cursor = cursor;
  };
