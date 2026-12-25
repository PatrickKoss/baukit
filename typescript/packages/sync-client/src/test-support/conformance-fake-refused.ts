import type {
  SyncConformanceEntityRef,
  SyncConformanceRefusedRowCallbacks,
  SyncConformanceRow,
  SyncConformanceRowVersion,
} from '../conformance.js';

export const UNKNOWN_TYPE = 'future';
export const UNIQUE_VALUE_TYPE = 'unique';
const CHILD_TYPE = 'item';
const PARENT_KEY = 'container:parent';

/** A row with the revision of the server state it is based on. */
export interface FakeStoredRow {
  row: SyncConformanceRow;
  revision: number;
}

export type FakeRows = Map<string, FakeStoredRow>;

export type FakeRefusedRowDefect =
  | 'refused row stops the page'
  | 'cursor moves past a refused row'
  | 'refused rows are never tried again'
  | 'refused row replaces a newer row'
  | 'unique values are not released'
  | 'storage failure counts as a refusal'
  | 'reset leaves the refused rows';

export type FakeRefusal = 'unreadable' | 'missing_reference' | 'conflict';

/** The rows that the app version on one device cannot read. */
export class FakeAppVersion {
  private readonly unreadable = new Set<string>();
  private updated = false;

  public refuse(row: SyncConformanceRowVersion): void {
    this.unreadable.add(versionKey(row));
  }

  public update(): void {
    this.updated = true;
  }

  public get name(): string {
    return this.updated ? '2.0.0' : '1.0.0';
  }

  public refusalOf(
    row: SyncConformanceRow,
    rows: ReadonlyMap<string, Pick<FakeStoredRow, 'row'>>,
  ): FakeRefusal | undefined {
    const isKnown = row.entityType !== UNKNOWN_TYPE && !this.unreadable.has(versionKey(row));
    if (!isKnown && !this.updated) return 'unreadable';
    if (row.entityType === CHILD_TYPE && !rows.has(PARENT_KEY)) return 'missing_reference';
    return hasTakenValue(row, rows) ? 'conflict' : undefined;
  }
}

export interface FakeRefusingDevice {
  app: FakeAppVersion;
  refused: FakeRows;
}

export const fakeRefusedRows: Pick<
  SyncConformanceRefusedRowCallbacks<FakeRefusingDevice>,
  'list' | 'refuse' | 'updateApp'
> = {
  list: (client) => [...client.refused.values()].map(({ row }) => row),
  refuse: (client, row) => {
    client.app.refuse(row);
  },
  updateApp: (client) => {
    client.app.update();
  },
};

/** The rows of one local transaction before it commits. */
export class StagedRows {
  public readonly rows: FakeRows;
  public readonly refused: FakeRows;

  public constructor(
    client: FakeRefusingDevice & { rows: FakeRows },
    private readonly app: FakeAppVersion,
    private readonly defects: ReadonlySet<string>,
  ) {
    this.rows = structuredClone(client.rows);
    this.refused = structuredClone(client.refused);
  }

  /** Applies a row with `merge`, or keeps it aside. Resolves to whether the app took it. */
  public take(remote: FakeStoredRow, merge: (rows: FakeRows) => void): boolean {
    const key = rowKey(remote.row);
    if ((this.refused.get(key)?.revision ?? 0) > remote.revision) return true;
    if (this.app.refusalOf(remote.row, this.rows) === undefined) {
      merge(this.rows);
      this.refused.delete(key);
      return true;
    }
    if (this.defects.has('refused row stops the page')) throw new Error('refused');
    if (!this.defects.has('cursor moves past a refused row')) this.keep(remote);
    return false;
  }

  public keep(remote: FakeStoredRow): void {
    this.refused.set(rowKey(remote.row), structuredClone(remote));
  }

  public retry(merge: (rows: FakeRows, remote: FakeStoredRow) => void): void {
    if (this.defects.has('refused rows are never tried again')) return;
    const apply = this.defects.has('refused row replaces a newer row') ? replaceRow : merge;
    let progress = true;
    while (progress) {
      progress = [...this.refused.values()]
        .map((remote) =>
          this.take(remote, (rows) => {
            apply(rows, remote);
          }),
        )
        .includes(true);
    }
    if (!this.defects.has('unique values are not released')) this.exchangeUniqueValues();
  }

  private exchangeUniqueValues(): void {
    const waiting = [...this.refused].filter(
      ([, { row }]) => this.app.refusalOf(row, this.rows) === 'conflict',
    );
    const exchanged = new Map([...this.rows, ...waiting]);
    if (waiting.some(([, { row }]) => hasTakenValue(row, exchanged))) return;
    for (const [key, remote] of waiting) {
      this.rows.set(key, remote);
      this.refused.delete(key);
    }
  }
}

export function rowKey({ entityType, entityId }: SyncConformanceEntityRef): string {
  return `${entityType}:${entityId}`;
}

function replaceRow(rows: FakeRows, remote: FakeStoredRow): void {
  rows.set(rowKey(remote.row), remote);
}

function versionKey(row: SyncConformanceRowVersion): string {
  return `${rowKey(row)}@${String(row.logicalTime)}`;
}

function hasTakenValue(
  { entityType, entityId, value }: SyncConformanceRow,
  rows: ReadonlyMap<string, Pick<FakeStoredRow, 'row'>>,
): boolean {
  if (entityType !== UNIQUE_VALUE_TYPE) return false;
  return [...rows.values()].some(
    ({ row }) => row.entityType === entityType && row.entityId !== entityId && row.value === value,
  );
}
