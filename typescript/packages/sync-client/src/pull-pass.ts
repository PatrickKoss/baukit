/**
 * Resync-pass rules shared with `baukit_sync::horizon`. A rebuild from cursor
 * zero is a pass. While its next cursor is below the owner's purge horizon,
 * each page returns `horizonRevision`, and the client sends that value back
 * with the cursor. The server accepts such a cursor while the owner's horizon
 * still equals it; a purge during the pass answers `resync_required` again.
 *
 * One revision can stamp several rows. A `(revision, id)` cursor that stands
 * inside the horizon's revision is still below the horizon, because the purge
 * may have removed a tombstone with a higher id.
 */

/** Pull request and page field that carries a resync pass's horizon. */
export const PASS_HORIZON_FIELD = 'horizonRevision';

/** Cursor that requests a full rebuild. */
export const FULL_RESYNC_CURSOR = 0;

/** Where a pull cursor stands. A plain number is past every row of that revision. */
export interface CursorPosition {
  readonly revision: number;
  /** Whether rows of `revision` with a higher id may still be to come. */
  readonly withinRevision: boolean;
}

function revisionOf(cursor: number | CursorPosition): number {
  return typeof cursor === 'number' ? cursor : cursor.revision;
}

function isBelow(cursor: number | CursorPosition, horizonRevision: number): boolean {
  if (typeof cursor === 'number' || !cursor.withinRevision) {
    return revisionOf(cursor) < horizonRevision;
  }
  return cursor.revision <= horizonRevision;
}

export type PullCursorVerdict = 'accept' | 'negative' | 'resync_required';

/**
 * Checks a pull cursor that may belong to a resync pass. `passHorizonRevision`
 * is the `horizonRevision` of the pass's previous page, or `null` outside a
 * pass. Only a pull page starts a pass: never copy the horizon of a
 * `resync_required` answer into it.
 */
export function checkPassCursor(
  cursor: number | CursorPosition,
  horizonRevision: number,
  passHorizonRevision: number | null,
): PullCursorVerdict {
  const revision = revisionOf(cursor);
  if (revision < FULL_RESYNC_CURSOR) return 'negative';
  if (passHorizonRevision === horizonRevision) return 'accept';
  if (revision > FULL_RESYNC_CURSOR && isBelow(cursor, horizonRevision)) return 'resync_required';
  return 'accept';
}

/** The `horizonRevision` a page returns for its next cursor, `null` once the pass is over. */
export function pagePassHorizon(
  next: number | CursorPosition,
  horizonRevision: number,
): number | null {
  return isBelow(next, horizonRevision) ? horizonRevision : null;
}
