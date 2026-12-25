import type { MaybePromise } from '@baukit/data-contracts';

import type { SQLiteConnection, StatementScope } from './statements.js';
import type { TransactionScope } from './transaction-scope.js';

const SAVEPOINT_PREFIX = 'baukit_nested_';

/** The statements that open, commit, and roll back one transaction level. */
interface Boundary {
  readonly begin: string;
  readonly commit: string;
  readonly rollback: string;
}

export const ROOT_BOUNDARY: Boundary = {
  begin: 'BEGIN IMMEDIATE',
  commit: 'COMMIT',
  rollback: 'ROLLBACK',
};

type LevelWork<TResult> = (level: TransactionLevel) => MaybePromise<TResult>;

/** One open transaction or savepoint. Only the innermost open level accepts work. */
export class TransactionLevel implements StatementScope {
  private nestedOpen = false;

  public constructor(
    private readonly scope: TransactionScope,
    private readonly depth = 0,
  ) {}

  public assertAvailable(): void {
    this.scope.assertAvailable();
    this.assertNoNestedOpen();
  }

  public run<TResult>(
    statement: (connection: SQLiteConnection) => Promise<TResult>,
  ): Promise<TResult> {
    return this.scope.run(statement);
  }

  /** Runs `work` in a savepoint that is released when it resolves and rolled back when it rejects. */
  public async nest<TResult>(work: LevelWork<TResult>): Promise<TResult> {
    this.assertAvailable();
    this.nestedOpen = true;
    try {
      await this.scope.settled();
      const nested = new TransactionLevel(this.scope.nested(), this.depth + 1);
      return await runInBoundary(
        savepointAt(nested.depth),
        async (source) => {
          this.scope.assertAvailable();
          await this.scope.run((connection) => connection.execAsync(source));
        },
        () => nested.complete(work),
      );
    } finally {
      this.nestedOpen = false;
    }
  }

  public complete<TResult>(work: LevelWork<TResult>): Promise<TResult> {
    return this.scope.complete(async () => {
      const result = await work(this);
      this.assertNoNestedOpen();
      return result;
    });
  }

  private assertNoNestedOpen(): void {
    if (this.nestedOpen) {
      throw new TypeError(
        'A nested SQLite transaction is open. Use the nested transaction until it settles.',
      );
    }
  }
}

function savepointAt(depth: number): Boundary {
  const name = `${SAVEPOINT_PREFIX}${String(depth)}`;
  return {
    begin: `SAVEPOINT ${name}`,
    commit: `RELEASE ${name}`,
    rollback: `ROLLBACK TO ${name}; RELEASE ${name}`,
  };
}

type Execute = (source: string) => Promise<void>;

/** Commits the boundary when `work` resolves and rolls it back when it rejects. */
export async function runInBoundary<TResult>(
  boundary: Boundary,
  execute: Execute,
  work: () => Promise<TResult>,
): Promise<TResult> {
  await execute(boundary.begin);
  try {
    const result = await work();
    await execute(boundary.commit);
    return result;
  } catch (cause) {
    await rollback(boundary, execute);
    throw cause;
  }
}

/** Keeps the original failure when SQLite has already rolled the transaction back. */
async function rollback(boundary: Boundary, execute: Execute): Promise<void> {
  try {
    await execute(boundary.rollback);
  } catch {
    return;
  }
}
