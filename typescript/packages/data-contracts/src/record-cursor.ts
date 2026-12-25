const CURSOR_PREFIX = 'record:';

/** The opaque cursor of `RecordStore.list` after the record with this ID. */
export function encodeRecordCursor(id: string): string {
  return `${CURSOR_PREFIX}${encodeURIComponent(id)}`;
}

/**
 * The ID after which a page of `RecordStore.list` goes on, or `undefined` for the first page.
 * Throws a `TypeError` for text that is no cursor and for a cursor of another `prefix`.
 */
export function decodeRecordCursor(
  cursor: string | null | undefined,
  prefix: string,
): string | undefined {
  if (cursor === undefined || cursor === null) return undefined;
  if (!cursor.startsWith(CURSOR_PREFIX)) {
    throw new TypeError('Invalid record cursor.');
  }
  const id = decodeId(cursor.slice(CURSOR_PREFIX.length));
  if (!id.startsWith(prefix)) {
    throw new TypeError('The record cursor belongs to another prefix.');
  }
  return id;
}

function decodeId(encoded: string): string {
  try {
    return decodeURIComponent(encoded);
  } catch (cause) {
    throw new TypeError('Invalid record cursor.', { cause });
  }
}
