export interface BackOrReplaceNavigation<Route extends string = string> {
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

export function browserNavigation(browser: Window = window): BackOrReplaceNavigation {
  return {
    canGoBack: () => browser.history.length > 1,
    back: () => {
      browser.history.back();
    },
    replace: (destination) => {
      browser.location.replace(destination);
    },
  };
}
