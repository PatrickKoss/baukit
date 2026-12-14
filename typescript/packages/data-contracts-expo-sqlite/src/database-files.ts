import type { ExpoSqliteDatabase } from './queued-database.js';

/** Pass `openDatabaseAsync` and `deleteDatabaseAsync` from `expo-sqlite`. */
export interface ExpoSqliteFiles<
  TDatabase extends Pick<ExpoSqliteDatabase, 'closeAsync' | 'execAsync'>,
> {
  readonly openDatabase: (databaseName: string) => Promise<TDatabase>;
  readonly deleteDatabase: (databaseName: string) => Promise<void>;
}

async function removeWriteAheadLog(
  files: ExpoSqliteFiles<Pick<ExpoSqliteDatabase, 'closeAsync' | 'execAsync'>>,
  databaseName: string,
): Promise<void> {
  const database = await files.openDatabase(databaseName);
  try {
    await database.execAsync('PRAGMA journal_mode = DELETE');
  } finally {
    await database.closeAsync();
  }
}

/**
 * Deletes a closed database with its `-wal` and `-shm` files, which `deleteDatabaseAsync` leaves
 * behind after a crash. Succeeds when the database is already gone.
 */
export async function deleteExpoSqliteDatabase(
  files: ExpoSqliteFiles<Pick<ExpoSqliteDatabase, 'closeAsync' | 'execAsync'>>,
  databaseName: string,
): Promise<void> {
  try {
    await removeWriteAheadLog(files, databaseName);
  } catch {
    await files.deleteDatabase(databaseName);
    await removeWriteAheadLog(files, databaseName);
  }
  await files.deleteDatabase(databaseName);
}
