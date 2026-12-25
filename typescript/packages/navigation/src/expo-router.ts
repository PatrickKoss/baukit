import { useRouter, type Href } from 'expo-router';
import { useCallback } from 'react';
import { Platform } from 'react-native';

import { browserNavigation } from './back-or-replace.js';
import { ignoresDismissTo, useHiddenTargetReport } from './expo-pop-target.js';

export { useOpenLink } from './expo-open-link.js';
export { pageOfOneRecord } from './expo-page-of-one-record.js';
export { pressSection, type SectionTabs } from './expo-section.js';
export { fullTabHistory } from './expo-tab-history.js';
export { useWebHistorySnapshot } from './expo-web-history.js';

/**
 * Returns the action of a Back button. It goes to the screen the user came from, and to `fallback`
 * when the app has none, as after a deep link. On the web it does what browser Back does, so it also
 * works after a reload, and it never leaves the app. `fallback` is the parent of the screen.
 *
 * A button whose label names its target, such as "Back to items", uses `useGoUp` instead: browser
 * history can lead elsewhere, as when a section reopens on its last detail screen.
 *
 * On a page that also opens signed out, choose a `fallback` that is open in both states, such as
 * `signedIn ? '/' : '/sign-in'`. A development build throws when a route guard hides it.
 */
export function useGoBack(fallback: Href): () => void {
  const router = useRouter();
  const reportHidden = useHiddenTargetReport('useGoBack');
  return useCallback(() => {
    const browser = Platform.OS === 'web' ? browserNavigation() : undefined;
    if (browser?.canGoBack?.() === true) browser.back();
    else if (router.canGoBack()) router.back();
    else {
      reportHidden(fallback);
      router.replace(fallback);
    }
  }, [router, fallback, reportHidden]);
}

/**
 * Returns the action of a button that names where it goes, such as "Back to items". It always arrives
 * at `destination`, on every platform. When a screen below in the stack shows `destination`, it pops
 * back to it, so that screen keeps its state. Otherwise it replaces the current screen with
 * `destination`, also in another tab and on a screen of `Tabs` without a stack of its own, where
 * `router.dismissTo` does nothing. It never follows browser history. A development build throws when
 * a route guard hides `destination`, because the button then does nothing.
 */
export function useGoUp(destination: Href): () => void {
  const router = useRouter();
  const reportHidden = useHiddenTargetReport('useGoUp');
  return useCallback(() => {
    reportHidden(destination);
    if (ignoresDismissTo(destination)) router.replace(destination);
    else router.dismissTo(destination);
  }, [router, destination, reportHidden]);
}
