/**
 * Resync-pass rules shared with `baukit_sync::horizon`. A rebuild from cursor
 * zero is a pass. While its next cursor is below the owner's purge horizon,
 * each page returns `horizonRevision`, and the client sends that value back
 * with the cursor. The server accepts such a cursor while the owner's horizon
 * still equals it; a purge during the pass answers `resync_required` again.
 */

/** Pull request and page field that carries a resync pass's horizon. */
export const PASS_HORIZON_FIELD = 'horizonRevision';

/** Cursor that requests a full rebuild. */
export const FULL_RESYNC_CURSOR = 0;

export type PullCursorVerdict = 'accept' | 'negative' | 'resync_required';

/**
 * Checks a pull cursor that may belong to a resync pass. `passHorizonRevision`
 * is the `horizonRevision` of the pass's previous page, or `null` outside a
 * pass. Only a pull page starts a pass: never copy the horizon of a
 * `resync_required` answer into it.
 */
export function checkPassCursor(
  cursor: number,
  horizonRevision: number,
  passHorizonRevision: number | null,
): PullCursorVerdict {
  if (cursor < FULL_RESYNC_CURSOR) return 'negative';
  if (passHorizonRevision === horizonRevision) return 'accept';
  if (cursor > FULL_RESYNC_CURSOR && cursor < horizonRevision) return 'resync_required';
  return 'accept';
}

/** The `horizonRevision` a page returns for its next cursor, `null` once the pass is over. */
export function pagePassHorizon(nextRevision: number, horizonRevision: number): number | null {
  return nextRevision < horizonRevision ? horizonRevision : null;
}
