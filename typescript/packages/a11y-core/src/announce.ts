import { AccessibilityInfo, Platform } from 'react-native';

import { announce as announceOnWeb, type AnnounceOptions } from './announce-web.js';

export { DEFAULT_LIVE_REGION_ID, type AnnounceOptions } from './announce-web.js';

/**
 * Announces an outcome without requiring a visible live-region component. On iOS a message waits for the
 * ones before it, and an assertive one interrupts them.
 */
export function announce(message: string, options: AnnounceOptions = {}): void {
  if (Platform.OS === 'web') {
    announceOnWeb(message, options);
    return;
  }
  const trimmed = message.trim();
  if (!trimmed) return;
  if (options.assertive === true) {
    AccessibilityInfo.announceForAccessibility(trimmed);
  } else {
    AccessibilityInfo.announceForAccessibilityWithOptions(trimmed, { queue: true });
  }
}
