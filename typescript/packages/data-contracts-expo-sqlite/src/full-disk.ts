import { StorageError, normalizeStorageError } from '@baukit/data-contracts';

/** SQLite's text for the result code SQLITE_FULL. Expo passes it on inside a longer message. */
const FULL_DISK_MESSAGE = 'database or disk is full';

/** `normalizeStorageError`, which also knows the full disk of SQLite. */
export function normalizeSqliteError(cause: unknown): unknown {
  if (
    cause instanceof Error &&
    !(cause instanceof StorageError) &&
    cause.message.includes(FULL_DISK_MESSAGE)
  ) {
    return new StorageError(
      'storage_quota_exceeded',
      'The disk is full; the write was not saved.',
      {
        cause,
      },
    );
  }
  return normalizeStorageError(cause);
}
