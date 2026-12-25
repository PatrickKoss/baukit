import { StorageError } from '@baukit/data-contracts';

import type {
  SQLiteConnection,
  SQLiteTransactionConnection,
  StatementRunner,
} from './statements.js';

interface Loss {
  readonly cause: unknown;
}

/**
 * The connection of one open transaction. SQLite can roll a transaction back by itself, for
 * example when the disk is full, and then commits every later statement on its own. Statements
 * therefore run one at a time, and none runs once a failed one has ended the transaction.
 */
export class TransactionConnection implements StatementRunner {
  private last: Promise<unknown> = Promise.resolve();
  private loss: Loss | undefined;

  public constructor(private readonly connection: SQLiteTransactionConnection) {}

  public run<TResult>(
    statement: (connection: SQLiteConnection) => Promise<TResult>,
  ): Promise<TResult> {
    const result = this.last.then(async () => {
      this.assertNotLost();
      try {
        return await statement(this.connection);
      } catch (cause) {
        await this.checkTransaction(cause);
        throw cause;
      }
    });
    this.last = result.catch(() => undefined);
    return result;
  }

  /** Throws the failure with which SQLite rolled the transaction back. */
  public throwLoss(): void {
    if (this.loss !== undefined) {
      throw this.loss.cause;
    }
  }

  private assertNotLost(): void {
    if (this.loss !== undefined) {
      throw new StorageError('storage_closed', 'SQLite has rolled the transaction back.', {
        cause: this.loss.cause,
      });
    }
  }

  private async checkTransaction(cause: unknown): Promise<void> {
    const open = await this.connection.isInTransactionAsync().catch(() => false);
    if (!open) {
      this.loss = { cause };
    }
  }
}
