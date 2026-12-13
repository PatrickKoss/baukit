import { useRouter, type Href } from 'expo-router';
import { useCallback } from 'react';
import { Platform } from 'react-native';

import { browserNavigation } from './back-or-replace.js';

export { pressSection, type SectionTabs } from './expo-section.js';
export { fullTabHistory } from './expo-tab-history.js';
export { useWebHistorySnapshot } from './expo-web-history.js';

/**
 * Returns the action of a Back button. It goes to the screen the user came from, and to `fallback`
 * when the app has none, as after a deep link. On the web it does what browser Back does, so it also
 * works after a reload, and it never leaves the app. `fallback` is the parent of the screen.
 */
export function useGoBack(fallback: Href): () => void {
  const router = useRouter();
  return useCallback(() => {
    const browser = Platform.OS === 'web' ? browserNavigation() : undefined;
    if (browser?.canGoBack?.() === true) browser.back();
    else if (router.canGoBack()) router.back();
    else router.replace(fallback);
  }, [router, fallback]);
}
