import type { JsonValue, MaybePromise } from './contracts.js';

/**
 * Why the app refused a row. `unknown_type` and `invalid` need a newer app, `missing_reference`
 * needs the parent, and `conflict` needs the row that still holds the unique value.
 */
export type RowRefusal = 'unknown_type' | 'invalid' | 'missing_reference' | 'conflict';

/** One row as the server sent it. */
export interface PulledRow {
  readonly type: string;
  readonly id: string;
  /** The server's revision of the row. */
  readonly revision: number;
  /** The row before the app parsed it, so that a newer app can read what this one cannot. */
  readonly content: JsonValue;
}

/** A pulled row that the app refused. It holds personal data like the row itself. */
export interface RefusedRow extends PulledRow {
  readonly refusal: RowRefusal;
  /** When the app first refused this revision, in epoch milliseconds. */
  readonly refusedAt: number;
  /** The app version that refused the row last. */
  readonly appVersion: string;
}

/** The refused rows of one partition, stored in its own database. */
export interface RefusedRowStore {
  /** Returns `undefined` when the row is not kept. */
  get(type: string, id: string): Promise<RefusedRow | undefined>;
  /** Inserts the row, or replaces the kept row with the same type and ID. */
  put(row: RefusedRow): Promise<void>;
  /** Deletes a kept row if present. Deleting a missing row is a no-op. */
  delete(type: string, id: string): Promise<void>;
  list(): Promise<readonly RefusedRow[]>;
  /** Deletes every kept row. A full resync calls it in the transaction that resets the cursor. */
  clear(): Promise<void>;
}

/** The part of an open transaction that `applyPulledRows` needs. */
export interface RowTransaction<TContext> {
  readonly refusedRows: RefusedRowStore;
  /**
   * Runs `work` inside the open transaction and undoes its writes when it rejects. The rejection
   * reaches the caller, and the transaction goes on.
   */
  attempt<TResult>(work: (context: TContext) => MaybePromise<TResult>): Promise<TResult>;
}

/** Thrown by `applyRow` when the app cannot take a row. */
export class RowRefusedError extends Error {
  public override readonly name = 'RowRefusedError';

  public constructor(
    public readonly refusal: RowRefusal,
    options?: ErrorOptions,
  ) {
    super(`The app refused a pulled row: ${refusal}`, options);
  }
}

export interface ApplyPulledRowsOptions<TContext> {
  /** The transaction that also stores the cursor of the page. */
  readonly transaction: RowTransaction<TContext>;
  readonly rows: readonly PulledRow[];
  /** Whether this was the last page. Rows kept by earlier pulls are tried again then. */
  readonly pullCompleted: boolean;
  /** The running app version. Rows that another version could not read are tried again. */
  readonly appVersion: string;
  /**
   * Parses one row and writes it, unless the local row is newer. Throws `RowRefusedError`, or an
   * error that `refusalOf` knows, when the app cannot take the row.
   */
  readonly applyRow: (context: TContext, row: PulledRow) => Promise<void>;
  /**
   * Sets the unique columns of the local row to a value that no row has, so that rows can swap
   * them. Changes nothing else. `applyRow` writes the row afterwards, or both are undone.
   */
  readonly releaseUniqueValues?: (context: TContext, row: PulledRow) => Promise<void>;
  /** Maps an error of the database to a refusal. Every other error rejects the whole call. */
  readonly refusalOf?: (error: unknown) => RowRefusal | undefined;
  /** Epoch milliseconds. Defaults to the current time. */
  readonly now?: number;
}

/** A number of refused rows, safe to report because it holds no content and no ID. */
export interface RefusedRowReport {
  readonly type: string;
  readonly refusal: RowRefusal;
  readonly count: number;
}

export interface RefusedRowCounts {
  readonly count: number;
  /** Rows that a newer app can read, refused with `unknown_type` or `invalid`. */
  readonly needsUpdate: number;
  /** Rows that wait for another row, refused with `missing_reference` or `conflict`. */
  readonly waiting: number;
  readonly byType: readonly { readonly type: string; readonly count: number }[];
}

/** A kept row holds a copy of the server's data, so it goes after this time at the latest. */
export const REFUSED_ROW_MAX_AGE_MS = 90 * 24 * 60 * 60 * 1000;

/**
 * Applies the rows of a pulled page and keeps the ones the app refuses, so that one row does not
 * stop the pull. Store the cursor in the same transaction afterwards. Resolves to the rows that
 * this call refused for the first time.
 *
 * All rows go into one attempt first. When the app refuses one of them, that attempt is undone and
 * every row gets its own, so `applyRow` can get the same row more than once.
 *
 * Also takes the server's rows from a push answer. Any error that is not a refusal, for example a
 * full disk, rejects the call. Let it fail the transaction.
 */
export async function applyPulledRows<TContext>(
  options: ApplyPulledRowsOptions<TContext>,
): Promise<readonly RefusedRowReport[]> {
  const run = new PulledRowRun(options);
  await run.readKeptRows();
  await run.applyPage();
  if (options.pullCompleted) run.addKeptRows();
  await run.retry();
  return run.store();
}

/** Counts the kept rows for the sync status. */
export async function countRefusedRows(store: RefusedRowStore): Promise<RefusedRowCounts> {
  const rows = await store.list();
  const counts = countBy(rows, ({ type }) => type);
  const waiting = rows.filter(({ refusal }) => waitsForOtherRow(refusal)).length;
  return {
    count: rows.length,
    needsUpdate: rows.length - waiting,
    waiting,
    byType: [...counts].map(([type, { length }]) => ({ type, count: length })),
  };
}

/**
 * Whether a row has been kept for longer than `maxAgeMs`. Start a full resync then. It clears the
 * kept rows, and the server sends their current state again.
 */
export async function hasExpiredRefusedRows(
  store: RefusedRowStore,
  now: number = Date.now(),
  maxAgeMs: number = REFUSED_ROW_MAX_AGE_MS,
): Promise<boolean> {
  return (await store.list()).some(({ refusedAt }) => now - refusedAt > maxAgeMs);
}

class BlockedRowError extends Error {
  public constructor(public readonly row: RefusedRow) {
    super('A row of the group is still refused.');
  }
}

class PulledRowRun<TContext> {
  /** The refused rows to write, with `undefined` for a kept row that is now applied. */
  private readonly outcomes = new Map<string, RefusedRow | undefined>();
  private readonly keptBefore = new Map<string, RefusedRow>();
  private readonly now: number;

  public constructor(private readonly options: ApplyPulledRowsOptions<TContext>) {
    this.now = options.now ?? Date.now();
  }

  public async readKeptRows(): Promise<void> {
    for (const row of await this.options.transaction.refusedRows.list()) {
      this.keptBefore.set(rowKey(row), row);
    }
  }

  public async applyPage(): Promise<void> {
    const rows = this.options.rows.filter((row) => !this.isOutdated(row));
    if (rows.length > 1 && (await this.tryTogether(rows))) return;
    for (const row of rows) {
      if (!this.isOutdated(row)) await this.try(row);
    }
  }

  public addKeptRows(): void {
    for (const [key, row] of this.keptBefore) {
      if (!this.outcomes.has(key)) this.outcomes.set(key, row);
    }
  }

  public async retry(): Promise<void> {
    let progress = true;
    while (progress) {
      progress = false;
      for (const row of this.refused().filter((refused) => this.canChange(refused))) {
        if (await this.try(row)) progress = true;
      }
      if (!progress) progress = await this.exchangeUniqueValues();
    }
  }

  public async store(): Promise<readonly RefusedRowReport[]> {
    const { refusedRows } = this.options.transaction;
    for (const [key, row] of this.outcomes) {
      const before = this.keptBefore.get(key);
      if (row === before) continue;
      if (row !== undefined) await refusedRows.put(row);
      else if (before !== undefined) await refusedRows.delete(before.type, before.id);
    }
    const added = this.refused().filter(
      (row) => this.keptBefore.get(rowKey(row))?.revision !== row.revision,
    );
    return [...countBy(added, ({ type, refusal }) => JSON.stringify([type, refusal])).values()].map(
      ([first, ...others]) => ({
        type: first.type,
        refusal: first.refusal,
        count: others.length + 1,
      }),
    );
  }

  private refused(): RefusedRow[] {
    return [...this.outcomes.values()].filter((row) => row !== undefined);
  }

  /** A row that this app version cannot read stays unreadable until the app is updated. */
  private canChange({ refusal, appVersion }: RefusedRow): boolean {
    return waitsForOtherRow(refusal) || appVersion !== this.options.appVersion;
  }

  /** Whether the device already keeps a newer revision of the row. */
  private isOutdated(row: PulledRow): boolean {
    const key = rowKey(row);
    const kept = this.outcomes.has(key) ? this.outcomes.get(key) : this.keptBefore.get(key);
    return kept !== undefined && kept.revision > row.revision;
  }

  /** Resolves to whether the app took every row. Otherwise it took none. */
  private async tryTogether(rows: readonly PulledRow[]): Promise<boolean> {
    const { transaction, applyRow } = this.options;
    try {
      await transaction.attempt(async (context) => {
        for (const row of rows) await applyRow(context, row);
      });
    } catch (error) {
      this.refusalOf(error);
      return false;
    }
    for (const row of rows) this.outcomes.set(rowKey(row), undefined);
    return true;
  }

  /** Resolves to whether the app took the row. */
  private async try(row: PulledRow): Promise<boolean> {
    const { transaction, applyRow } = this.options;
    try {
      await transaction.attempt((context) => applyRow(context, row));
    } catch (error) {
      this.outcomes.set(rowKey(row), this.refusedRow(row, this.refusalOf(error)));
      return false;
    }
    this.outcomes.set(rowKey(row), undefined);
    return true;
  }

  private refusalOf(error: unknown): RowRefusal {
    if (error instanceof RowRefusedError) return error.refusal;
    const refusal = this.options.refusalOf?.(error);
    if (refusal === undefined) throw error;
    return refusal;
  }

  private refusedRow({ type, id, revision, content }: PulledRow, refusal: RowRefusal): RefusedRow {
    const before = this.keptBefore.get(rowKey({ type, id }));
    const refusedAt = before?.revision === revision ? before.refusedAt : this.now;
    return {
      type,
      id,
      revision,
      content,
      refusal,
      refusedAt,
      appVersion: this.options.appVersion,
    };
  }

  /** Applies the largest set of conflicting rows that only wait for each other. */
  private async exchangeUniqueValues(): Promise<boolean> {
    const { releaseUniqueValues } = this.options;
    if (releaseUniqueValues === undefined) return false;
    let group = this.refused().filter(({ refusal }) => refusal === 'conflict');
    while (group.length > 1) {
      const blocked = await this.applyGroup(group, releaseUniqueValues);
      if (blocked === undefined) {
        for (const row of group) this.outcomes.set(rowKey(row), undefined);
        return true;
      }
      group = group.filter((row) => row !== blocked);
    }
    return false;
  }

  /** Resolves to the first row that is still refused, with every write of the group undone. */
  private async applyGroup(
    group: readonly RefusedRow[],
    releaseUniqueValues: (context: TContext, row: PulledRow) => Promise<void>,
  ): Promise<RefusedRow | undefined> {
    try {
      await this.options.transaction.attempt(async (context) => {
        for (const row of group) await releaseUniqueValues(context, row);
        for (const row of group) await this.applyInGroup(context, row);
      });
      return undefined;
    } catch (error) {
      if (error instanceof BlockedRowError) return error.row;
      throw error;
    }
  }

  private async applyInGroup(context: TContext, row: RefusedRow): Promise<void> {
    try {
      await this.options.applyRow(context, row);
    } catch (error) {
      this.refusalOf(error);
      throw new BlockedRowError(row);
    }
  }
}

function waitsForOtherRow(refusal: RowRefusal): boolean {
  return refusal === 'missing_reference' || refusal === 'conflict';
}

function rowKey({ type, id }: Pick<PulledRow, 'type' | 'id'>): string {
  return JSON.stringify([type, id]);
}

function countBy<T>(items: readonly T[], keyOf: (item: T) => string): Map<string, [T, ...T[]]> {
  const groups = new Map<string, [T, ...T[]]>();
  for (const item of items) {
    const group = groups.get(keyOf(item));
    if (group === undefined) groups.set(keyOf(item), [item]);
    else group.push(item);
  }
  return groups;
}
