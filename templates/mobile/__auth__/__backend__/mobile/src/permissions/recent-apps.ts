/** Whether a secret may be drawn now. Only Android needs a mark first, see `recent-apps.android.ts`. */
export function useHiddenFromRecentApps(): boolean {
  return true;
}
