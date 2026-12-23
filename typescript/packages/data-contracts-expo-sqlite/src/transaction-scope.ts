import { type MaybePromise, StorageError } from '@baukit/data-contracts';

import type { SQLiteConnection, StatementScope } from './statements.js';
import type { TransactionConnection } from './transaction-connection.js';

/**
 * Statements on an open transaction's connection. A nested scope passes its enclosing one, which
 * then waits for the nested statements too and refuses new ones for both once it has ended.
 */
export class TransactionScope implements StatementScope {
  private active = true;
  private readonly running = new Set<Promise<unknown>>();

  public constructor(
    private readonly connection: TransactionConnection,
    private readonly enclosing?: TransactionScope,
  ) {}

  public assertAvailable(): void {
    if (!this.active) {
      throw new StorageError('storage_closed', 'The transaction context is no longer active.');
    }
    this.enclosing?.assertAvailable();
  }

  public run<TResult>(
    statement: (connection: SQLiteConnection) => Promise<TResult>,
  ): Promise<TResult> {
    const result = this.connection.run(statement);
    this.track(result);
    return result;
  }

  public nested(): TransactionScope {
    return new TransactionScope(this.connection, this);
  }

  /**
   * Runs the transaction callback, then refuses new statements and waits for the running ones, so
   * the caller can commit or roll back. Rejects with the callback's error, or with the error of a
   * statement that failed after the callback resolved. The failure with which SQLite rolled the
   * transaction back by itself comes before both.
   */
  public async complete<TResult>(work: () => MaybePromise<TResult>): Promise<TResult> {
    let result: TResult;
    try {
      result = await work();
    } catch (cause) {
      this.active = false;
      await this.settled();
      this.connection.throwLoss();
      throw cause;
    }
    this.active = false;
    const [failure] = await this.settled();
    this.connection.throwLoss();
    if (failure !== undefined) {
      throw failure.reason;
    }
    return result;
  }

  /** Waits for the running statements and returns the failed ones in the order they started. */
  public async settled(): Promise<readonly PromiseRejectedResult[]> {
    const outcomes = await Promise.allSettled(this.running);
    return outcomes.filter((outcome) => outcome.status === 'rejected');
  }

  private track(statement: Promise<unknown>): void {
    const forget = (): void => {
      this.running.delete(statement);
    };
    this.running.add(statement);
    void statement.then(forget, forget);
    this.enclosing?.track(statement);
  }
}
