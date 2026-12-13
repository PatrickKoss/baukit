export interface BackOrReplaceNavigation<Route extends string> {
  readonly canGoBack?: () => boolean;
  readonly back: () => void;
  readonly replace: (destination: Route) => void;
}

/** Goes back when there is history, otherwise replaces the route with `fallback`. */
export function backOrReplace<Route extends string>(
  navigation: BackOrReplaceNavigation<Route>,
  fallback: Route,
): void {
  if (navigation.canGoBack?.() === true) {
    navigation.back();
    return;
  }
  navigation.replace(fallback);
}

/** The parts of `window` that `browserNavigation` uses. */
export interface BrowserHistoryWindow {
  /** Missing in browsers without the Navigation API. */
  readonly navigation?: Pick<Navigation, 'canGoBack'> | undefined;
  readonly history: Pick<History, 'back'>;
  readonly location: Pick<Location, 'replace'>;
}

/**
 * The browser history as `backOrReplace` takes it. `canGoBack` is true when the entry behind the
 * current one is a page of this origin, so going back never leaves the app. It is false in a browser
 * without the Navigation API, because `history.length` also counts other sites and forward entries.
 */
export function browserNavigation(
  browser: BrowserHistoryWindow = window,
): BackOrReplaceNavigation<string> {
  return {
    canGoBack: () => browser.navigation?.canGoBack === true,
    back: () => {
      browser.history.back();
    },
    replace: (destination) => {
      browser.location.replace(destination);
    },
  };
}
