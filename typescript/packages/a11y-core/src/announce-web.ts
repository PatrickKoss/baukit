/** Default DOM id of the shared web live region. Override it per product. */
export const DEFAULT_LIVE_REGION_ID = 'baukit-announcer';

/** Long enough for a screen reader to take the text, which it then speaks when its turn comes. */
const MESSAGE_STAY_MS = 7_000;

const VISUALLY_HIDDEN =
  'position:absolute;width:1px;height:1px;padding:0;margin:-1px;overflow:hidden;clip:rect(0,0,0,0);white-space:nowrap;border:0;';

export interface AnnounceOptions {
  /** Interrupts the screen reader instead of waiting for a pause. */
  assertive?: boolean;
  /** DOM id of the web live region. Defaults to `DEFAULT_LIVE_REGION_ID`. */
  liveRegionId?: string;
}

function liveRegion(assertive: boolean, liveRegionId: string): HTMLElement | null {
  if (typeof document === 'undefined') return null;
  let region = document.getElementById(liveRegionId);
  if (!region) {
    region = document.createElement('div');
    region.id = liveRegionId;
    region.style.cssText = VISUALLY_HIDDEN;
    document.body.appendChild(region);
  }
  region.setAttribute('aria-atomic', 'false');
  region.setAttribute('aria-live', assertive ? 'assertive' : 'polite');
  region.setAttribute('role', assertive ? 'alert' : 'status');
  return region;
}

/**
 * Announces an outcome through a visually hidden ARIA live region. Each message is an element of its
 * own for 7 seconds, so messages of the same moment do not replace each other.
 */
export function announce(
  message: string,
  { assertive = false, liveRegionId = DEFAULT_LIVE_REGION_ID }: AnnounceOptions = {},
): void {
  const trimmed = message.trim();
  if (!trimmed) return;
  const region = liveRegion(assertive, liveRegionId);
  if (!region) return;
  const entry = document.createElement('div');
  entry.textContent = trimmed;
  region.appendChild(entry);
  setTimeout(() => {
    entry.remove();
  }, MESSAGE_STAY_MS);
}
