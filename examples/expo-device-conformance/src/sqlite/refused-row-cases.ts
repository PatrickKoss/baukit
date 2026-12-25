import { applyPulledRows, type PulledRow, RowRefusedError } from '@baukit/data-contracts';
import {
  ExpoSqliteConnection,
  SqliteRefusedRowStore,
  sqliteRowRefusal,
  sqliteRowTransaction,
} from '@baukit/data-contracts-expo-sqlite';

import { assertDeep, type Case, type CaseContext } from './harness';

const NAMESPACE = 'native-refused';

function pull(connection: ExpoSqliteConnection, rows: readonly PulledRow[]) {
  return connection.transaction((transaction) =>
    applyPulledRows({
      transaction: sqliteRowTransaction(transaction, NAMESPACE),
      rows,
      pullCompleted: true,
      appVersion: '1.0.0',
      refusalOf: sqliteRowRefusal,
      applyRow: async (context, { type, id, content }) => {
        if (typeof content !== 'string') throw new RowRefusedError('invalid');
        await context.run(
          type === 'child'
            ? 'INSERT INTO refused_children (id, parent_id) VALUES (?, ?)'
            : 'INSERT INTO refused_parents (id, slug) VALUES (?, ?)',
          id,
          content,
        );
      },
    }),
  );
}

export const refusedRowCases: readonly Case[] = [
  {
    name: 'real SQLite keeps the rows that a constraint refused',
    run: async ({ database }: CaseContext): Promise<void> => {
      const connection = new ExpoSqliteConnection(database);
      const refusedRows = new SqliteRefusedRowStore(database, NAMESPACE);
      await refusedRows.initialize();
      await connection.exec(`CREATE TABLE refused_parents (
  id TEXT PRIMARY KEY NOT NULL,
  slug TEXT NOT NULL UNIQUE CHECK (slug <> '')
);
CREATE TABLE refused_children (
  id TEXT PRIMARY KEY NOT NULL,
  parent_id TEXT NOT NULL REFERENCES refused_parents (id)
);`);
      const reports = await pull(connection, [
        { type: 'parent', id: 'first', revision: 1, content: 'one' },
        { type: 'parent', id: 'second', revision: 2, content: 'one' },
        { type: 'parent', id: 'third', revision: 3, content: '' },
        { type: 'child', id: 'child', revision: 4, content: 'late' },
      ]);
      assertDeep(
        reports,
        [
          { type: 'parent', refusal: 'conflict', count: 1 },
          { type: 'parent', refusal: 'invalid', count: 1 },
          { type: 'child', refusal: 'missing_reference', count: 1 },
        ],
        'a constraint was mapped to the wrong reason',
      );

      await pull(connection, [{ type: 'parent', id: 'late', revision: 5, content: 'two' }]);
      assertDeep(
        await connection.all('SELECT id FROM refused_children'),
        [{ id: 'child' }],
        'the child did not follow its parent',
      );
      assertDeep(
        (await refusedRows.list()).map(({ id }) => id),
        ['second', 'third'],
        'the wrong rows are still refused',
      );
    },
  },
];
