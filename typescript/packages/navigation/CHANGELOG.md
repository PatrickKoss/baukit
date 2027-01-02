# Changelog

## [Unreleased]

## 0.56.0

### Changed

- While the profile avatar shows the initials, the accessible name of its button or link starts with them, for example `AB, Account`. With a picture or `renderAvatar` the name stays `Account`, and the name of the menu does not change. Tests that look up the button by its exact name need the new one.

### Minor Changes

- Release the coordinated baukit 0.56.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.56.0
  - @baukit/ui-tokens@0.56.0

## 0.55.0

### Fixed

- `useWebHistorySnapshot` keeps the root layout mounted when browser Back or Forward leads to an entry from before a reload. Before, Expo Router started the whole app a second time there, and an app that starts its services in the root layout could stay on its loading page.

### Minor Changes

- Release the coordinated baukit 0.55.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.55.0
  - @baukit/ui-tokens@0.55.0

## 0.54.0

### Added

- A `memory` route can set `opensAt` so the web build opens that page after sign-in.
- `createHeldRouteGuard` and `useHeldParams` separate the address from one-time codes and pass the codes to the page from memory.

### Fixed

- In a web build, the dialog around an opened menu of `@baukit/navigation/native` has the name of the menu. Before, a screen reader found a dialog without a name.

### Minor Changes

- Release the coordinated baukit 0.54.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.54.0
  - @baukit/ui-tokens@0.54.0

## 0.53.0

- `useOpenLink` uses the tabs that are already there when pages lie above them, such as `settings` above `(tabs)`. The pages above close, Back shows what it shows after a start with the link, and the other tabs keep their state. Before, the link opened a second tab navigator above the first one.
- `fullTabHistory` keeps the start page below a link that arrives while the app still shows its own loading page. Before, Back closed the app.
- The bar and the rail on the web keep their height while an icon font loads. The icon box of an entry is 26 px high.
- `@baukit/navigation/web` marks the button of the section with the open page, and the button of a profile menu with the open page, with `aria-current="true"`. Before, a closed section told a screen reader nothing about the open page in it. `@baukit/navigation/native` already did this in a web build. Links and menu entries keep `aria-current="page"`. A style or test that matches any `[aria-current]` now also finds these buttons.
- On Android and iOS the initials of the profile keep a visible circle while the profile entry is selected. The circle had the same color as the selected entry. It now has the `background` of the theme there.
- `startScrollHistory` keeps a restored position when a shorter screen follows, also one that is gone within a frame, and waits for a page that takes longer than 5 seconds to load. Before, it stopped once the position had held for 300 ms, and a later screen as high as the window left the page at the top. It stops when the user acts, the app scrolls or another page opens. If the page scrolls up within two frames of a change of the DOM, the restored position comes back, at most twice for each visit.
- New: `stopScrollRestore()` gives up the restored position of the open page. Call it right before your own scroll on a screen that always opens at the top or at its heading, such as a first-run wizard.

### Minor Changes

- Release the coordinated baukit 0.53.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.53.0
  - @baukit/ui-tokens@0.53.0

## 0.52.0

- New: `useOpenLink` in `@baukit/navigation/expo-router`, for a link that the app opens itself, for example after a sign-in. In a section whose layout names its `initialRouteName`, Back then shows the start page of the section, as after a cold start with the link. `router.replace` opens the page alone, so Back on Android closes the app. The address of the page stays the one of the link. In a browser the hook is `router.replace`.
- New: `pageOfOneRecord` in `@baukit/navigation/expo-router`, the `screenLayout` of a `Stack` or of `Tabs` with pages such as `items/[id]`. The page starts anew when its path names another record, for example after a link. Expo Router alone keeps the page open there, so a form could save the draft of one record into the next. The page keeps its state when only the query changes.
- The compact bar shows every entry at any text size. On Android and iOS it no longer scrolls sideways, which hid the last entry at large text sizes. Its labels follow the text size of the system as far as all of them fit, and are never smaller than at the normal size. If even that does not fit, the longest labels end in an ellipsis. The height of the bar and `useNavigationBarHeight` stay the same. An entry with a long label is wider than the others, and the padding beside a label is 2 instead of 8.
- The compact bar on the web does the same when the browser enlarges only the text. New custom properties, which the bar sets itself: `--bk-navigation-label-scale` and `--bk-navigation-columns`. A style of your own for the font size in the bar has to multiply by the first one.
- `useGoBack` and `useGoUp` throw in a development build and in tests when a route guard such as `Stack.Protected` hides their target. Expo Router ignores the action there without a message, so the button did nothing. A page that also opens signed out needs a target for both states, such as `signedIn ? '/' : '/sign-in'`. A production build behaves as before.
- On Android every entry of the bar, the rail, the menus and the section picker can be pressed with a switch or a keyboard. Before, only one entry was clickable for them, because the single tab stop of the web also applied there. Touch worked.
- `createRouteGuard` takes `keepQuery`, the query parameters that each route keeps. The guard then drops all others and the fragment, so an app can store the result.
- `createRouteGuard` takes `storage`, which says for each route with a placeholder whether an app may store it. The guard returns `null` for a `memory` route, such as `/invite/[token]`. A guard with options and such a route does not compile without it. New type: `RouteStorage`.
- New: `createSignInReturn` keeps a route of the app in a storage of the browser until the sign-in ends, and checks it when it stores and when it reads.
- `startScrollHistory` saves the position of the last scroll event when the page unloads. A page that reflows while it unloads, for example after a font swap, no longer saves a position a few pixels off, also in the middle of the page where scroll anchoring moved it.
- The open entry of the native tabs keeps `fontWeight`, 400 by default, when a font family is set without `activeFontWeight`. Android no longer shows Roboto there for a family with a single file.
- New: `lineHeightStyle(lineHeight)` in `@baukit/navigation/native` gives any text of an app the same rule as the labels below.
- On Android with an enlarged font size, the labels of the rail, the menus and the section picker use the line height of their font instead of `lineHeight`. Android 14 and newer enlarge the letters more than a small `lineHeight`, which cut the lower part of g, j and p. At the normal font size, on iOS and on the web nothing changes.
- In a web build with `react-native-web`, the navigation of `@baukit/navigation/native` tells a screen reader which sections, menus and section pickers are open, with `aria-expanded`. A button for the open section, or for a profile menu with the open page, has `aria-current="true"`. Before, `react-native-web` dropped both states. Links and menu entries keep `aria-current="page"`, and Android and iOS announce the same as before.
- Test with Playwright 1.66.1.

### Minor Changes

- Release the coordinated baukit 0.52.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.52.0
  - @baukit/ui-tokens@0.52.0

## 0.51.4

- `useGoUp(destination)` also works on a screen that is a tab itself, because its folder below `Tabs` has no `Stack` layout. Expo Router sends `router.dismissTo` to the tab navigator there, which ignores it, so the button did nothing and no build logged a message. `useGoUp` now replaces the screen whenever the navigator that gets the action is not a stack. `router.canDismiss()` does not tell this: it is also true because of a stack around the tabs. A product that added a nested `Stack` as a workaround can keep it.
- `useGoUp(destination)` also reaches a destination in another tab. The tab navigator gets that action too, so the button did nothing.
- `fullTabHistory` skips an entry with the same screen and parameters as the open one when the user presses Back. After a cold start in a section with its own `Stack`, a `router.replace` or `useGoUp` back to the first screen added that screen a second time, and one Back press changed nothing. The same happened when the stack of the section still held the earlier screen, and in a tab without a stack that opened again with its earlier parameters. When no other entry is left, `router.canGoBack()` returns false. On the web, when a replace or new parameters lead back to the screen before, both share one browser entry.
- After a cold start on a screen with parameters, such as `/library?filter=open`, Back on Android and iOS returns to it with those parameters when `router.replace` or a normal navigation opened the same screen with others. It showed the later parameters before.

### Patch Changes

- Release the coordinated baukit 0.51.4 train.
- Updated dependencies
  - @baukit/a11y-core@0.51.4
  - @baukit/ui-tokens@0.51.4

## 0.51.3

### Patch Changes

- Release the coordinated baukit 0.51.3 train.
- Updated dependencies
  - @baukit/a11y-core@0.51.3
  - @baukit/ui-tokens@0.51.3

## 0.51.2

### Patch Changes

- Release the coordinated baukit 0.51.2 train.
- Updated dependencies
  - @baukit/a11y-core@0.51.2
  - @baukit/ui-tokens@0.51.2

## 0.51.1

### Patch Changes

- Release the coordinated baukit 0.51.1 train.
- Updated dependencies
  - @baukit/a11y-core@0.51.1
  - @baukit/ui-tokens@0.51.1

## 0.51.0

- `useGoUp(destination)` from `@baukit/navigation/expo-router` is the action of a button that names its destination, such as "Back to items". It pops to the destination when a screen below in the stack shows it and replaces the current screen with it otherwise, on Android, iOS and the web. `useGoBack` follows browser history on the web, so in a section that reopened on its last detail screen it opened the screen the user came from instead of the list.

### Minor Changes

- Release the coordinated baukit 0.51.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.51.0
  - @baukit/ui-tokens@0.51.0

## 0.50.0

### Minor Changes

- Release the coordinated baukit 0.50.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.50.0
  - @baukit/ui-tokens@0.50.0

## 0.49.3

### Patch Changes

- Release the coordinated baukit 0.49.3 train.
- Updated dependencies
  - @baukit/a11y-core@0.49.3
  - @baukit/ui-tokens@0.49.3

## 0.49.2

### Patch Changes

- Release the coordinated baukit 0.49.2 train.
- Updated dependencies
  - @baukit/a11y-core@0.49.2
  - @baukit/ui-tokens@0.49.2

## 0.49.1

### Patch Changes

- Release the coordinated baukit 0.49.1 train.
- Updated dependencies
  - @baukit/a11y-core@0.49.1
  - @baukit/ui-tokens@0.49.1

## 0.49.0

- Test with Playwright 1.66.0.
- `startScrollHistory` keeps the position of the last scroll when the page reflows to a shorter height while it unloads, so a reload at the bottom of a page returns there.

### Minor Changes

- Release the coordinated baukit 0.49.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.49.0
  - @baukit/ui-tokens@0.49.0

## 0.48.0

### Minor Changes

- Release the coordinated baukit 0.48.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.48.0
  - @baukit/ui-tokens@0.48.0

## 0.47.1

### Patch Changes

- Release the coordinated baukit 0.47.1 train.
- Updated dependencies
  - @baukit/a11y-core@0.47.1
  - @baukit/ui-tokens@0.47.1

## 0.47.0

### Minor Changes

- Release the coordinated baukit 0.47.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.47.0
  - @baukit/ui-tokens@0.47.0

## 0.46.0

- Breaking: `browserNavigation()` goes back only to a page of the app. It reads the Navigation API of
  the window it gets, not `history.length`. Without that API it opens the fallback.
- The new entry `@baukit/navigation/expo-router` has `useGoBack(fallback)`, `pressSection`,
  `fullTabHistory`, which corrects `router.replace` between tabs with `backBehavior="fullHistory"`, and
  `useWebHistorySnapshot`, which keeps the first page of a visit when browser Back returns to it.
- A profile with `href` takes `matches`, as items and menu entries do, for an address that differs from
  another page only in its query.
- `startScrollHistory()` opens a new page at the top and restores the position on Back and Forward in an
  app that writes `history.pushState` itself.

### Minor Changes

- Release the coordinated baukit 0.46.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.46.0
  - @baukit/ui-tokens@0.46.0

## 0.45.0

### Minor Changes

- Release the coordinated baukit 0.45.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.45.0
  - @baukit/ui-tokens@0.45.0

## 0.44.0

### Minor Changes

- Release the coordinated baukit 0.44.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.44.0
  - @baukit/ui-tokens@0.44.0

## 0.43.2

### Patch Changes

- Release the coordinated baukit 0.43.2 train.
- Updated dependencies
  - @baukit/a11y-core@0.43.2
  - @baukit/ui-tokens@0.43.2

## 0.43.1

### Patch Changes

- Release the coordinated baukit 0.43.1 train.
- Updated dependencies
  - @baukit/a11y-core@0.43.1
  - @baukit/ui-tokens@0.43.1

## 0.43.0

### Minor Changes

- Release the coordinated baukit 0.43.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.43.0
  - @baukit/ui-tokens@0.43.0

## 0.42.0

### Minor Changes

- Release the coordinated baukit 0.42.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.42.0
  - @baukit/ui-tokens@0.42.0

## 0.41.1

### Patch Changes

- Release the coordinated baukit 0.41.1 train.
- Updated dependencies
  - @baukit/a11y-core@0.41.1
  - @baukit/ui-tokens@0.41.1

## 0.41.0

- **Breaking:** for apps that copied `route-state.ts` from the template, the error variant of `DetailRouteState` carries the caught value instead of a message. `{ status: 'error'; message: string }` becomes `{ status: 'error'; error: unknown }`. Map `error` to a fixed text where the screen showed `message`.
- The README shows how to link to and guard a dynamic Expo route such as `app/items/[id].tsx`.
- `backOrReplace`, `browserNavigation` and `deriveDetailRouteState` for deep-linkable screens.
- **Breaking:** the navigation types take the app's route type as a required first parameter. `NavigationItem<NavigationIcon>` becomes `NavigationItem<AppRoute, NavigationIcon>`, and `NavigationSubItem`, `NavigationProfile`, `NavigationProfileMenuEntry`, `ActiveNavigation`, `Navigate`, `NavigationLinkProps`, `NavigationLinkRenderer`, `AppNavigationProps` and `SectionPickerProps` take it too. Pass `string` to keep the old behavior.
- Add `createRouteGuard`, which turns an untrusted string into one of the app's routes or `null`.

### Minor Changes

- Release the coordinated baukit 0.41.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.41.0
  - @baukit/ui-tokens@0.41.0

## 0.40.0

### Minor Changes

- Release the coordinated baukit 0.40.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.40.0
  - @baukit/ui-tokens@0.40.0

## 0.39.0

### Minor Changes

- Release the coordinated baukit 0.39.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.39.0
  - @baukit/ui-tokens@0.39.0

## 0.38.0

### Minor Changes

- Release the coordinated baukit 0.38.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.38.0
  - @baukit/ui-tokens@0.38.0

## 0.37.0

### Minor Changes

- Release the coordinated baukit 0.37.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.37.0
  - @baukit/ui-tokens@0.37.0

## 0.36.1

### Patch Changes

- Release the coordinated baukit 0.36.1 train.
- Updated dependencies
  - @baukit/a11y-core@0.36.1
  - @baukit/ui-tokens@0.36.1

## 0.36.0

### Minor Changes

- Release the coordinated baukit 0.36.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.36.0
  - @baukit/ui-tokens@0.36.0

## 0.35.1

### Patch Changes

- Release the coordinated baukit 0.35.1 train.
- Updated dependencies
  - @baukit/a11y-core@0.35.1
  - @baukit/ui-tokens@0.35.1

## 0.35.0

### Minor Changes

- Release the coordinated baukit 0.35.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.35.0
  - @baukit/ui-tokens@0.35.0

## 0.34.1

### Patch Changes

- Release the coordinated baukit 0.34.1 train.
- Updated dependencies
  - @baukit/a11y-core@0.34.1
  - @baukit/ui-tokens@0.34.1

## 0.34.0

### Minor Changes

- Release the coordinated baukit 0.34.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.34.0
  - @baukit/ui-tokens@0.34.0

## 0.33.0

### Minor Changes

- Release the coordinated baukit 0.33.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.33.0
  - @baukit/ui-tokens@0.33.0

## 0.32.0

### Minor Changes

- Release the coordinated baukit 0.32.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.32.0
  - @baukit/ui-tokens@0.32.0

## 0.31.0

### Minor Changes

- Release the coordinated baukit 0.31.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.31.0
  - @baukit/ui-tokens@0.31.0

## 0.30.6

### Patch Changes

- Release the coordinated baukit 0.30.6 train.
- Updated dependencies
  - @baukit/a11y-core@0.30.6
  - @baukit/ui-tokens@0.30.6

## 0.30.5

### Patch Changes

- Release the coordinated baukit 0.30.5 train.
- Updated dependencies
  - @baukit/a11y-core@0.30.5
  - @baukit/ui-tokens@0.30.5

## 0.30.4

### Patch Changes

- Release the coordinated baukit 0.30.4 train.
- Updated dependencies
  - @baukit/a11y-core@0.30.4
  - @baukit/ui-tokens@0.30.4

## 0.30.3

### Patch Changes

- Release the coordinated baukit 0.30.3 train.
- Updated dependencies
  - @baukit/a11y-core@0.30.3
  - @baukit/ui-tokens@0.30.3

## 0.30.2

### Patch Changes

- Release the coordinated baukit 0.30.2 train.
- Updated dependencies
  - @baukit/a11y-core@0.30.2
  - @baukit/ui-tokens@0.30.2

## 0.30.1

### Patch Changes

- Release the coordinated baukit 0.30.1 train.
- Updated dependencies
  - @baukit/a11y-core@0.30.1
  - @baukit/ui-tokens@0.30.1

## 0.30.0

### Minor Changes

- Release the coordinated baukit 0.30.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.30.0
  - @baukit/ui-tokens@0.30.0

## 0.29.0

### Minor Changes

- Release the coordinated baukit 0.29.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.29.0
  - @baukit/ui-tokens@0.29.0

## 0.28.8

### Patch Changes

- Release the coordinated baukit 0.28.8 train.
- Updated dependencies
  - @baukit/a11y-core@0.28.8
  - @baukit/ui-tokens@0.28.8

## 0.28.7

### Patch Changes

- Release the coordinated baukit 0.28.7 train.
- Updated dependencies
  - @baukit/a11y-core@0.28.7
  - @baukit/ui-tokens@0.28.7

## 0.28.6

### Patch Changes

- Release the coordinated baukit 0.28.6 train.
- Updated dependencies
  - @baukit/a11y-core@0.28.6
  - @baukit/ui-tokens@0.28.6

## 0.28.5

### Patch Changes

- Release the coordinated baukit 0.28.5 train.
- Updated dependencies
  - @baukit/a11y-core@0.28.5
  - @baukit/ui-tokens@0.28.5

## 0.28.4

### Patch Changes

- Release the coordinated baukit 0.28.4 train.
- Updated dependencies
  - @baukit/a11y-core@0.28.4
  - @baukit/ui-tokens@0.28.4

## 0.28.3

### Patch Changes

- Release the coordinated baukit 0.28.3 train.
- Updated dependencies
  - @baukit/a11y-core@0.28.3
  - @baukit/ui-tokens@0.28.3

## 0.28.2

### Patch Changes

- Release the coordinated baukit 0.28.2 train.
- Updated dependencies
  - @baukit/a11y-core@0.28.2
  - @baukit/ui-tokens@0.28.2

## 0.28.1

### Patch Changes

- Release the coordinated baukit 0.28.1 train.
- Updated dependencies
  - @baukit/a11y-core@0.28.1
  - @baukit/ui-tokens@0.28.1

## 0.28.0

### Minor Changes

- Release the coordinated baukit 0.28.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.28.0
  - @baukit/ui-tokens@0.28.0

## 0.27.4

### Patch Changes

- Release the coordinated baukit 0.27.4 train.
- Updated dependencies
  - @baukit/a11y-core@0.27.4
  - @baukit/ui-tokens@0.27.4

## 0.27.3

### Patch Changes

- Release the coordinated baukit 0.27.3 train.
- Updated dependencies
  - @baukit/a11y-core@0.27.3
  - @baukit/ui-tokens@0.27.3

## 0.27.2

### Patch Changes

- Release the coordinated baukit 0.27.2 train.
- Updated dependencies
  - @baukit/a11y-core@0.27.2
  - @baukit/ui-tokens@0.27.2

## 0.27.1

### Patch Changes

- Release the coordinated baukit 0.27.1 train.
- Updated dependencies
  - @baukit/a11y-core@0.27.1
  - @baukit/ui-tokens@0.27.1

## 0.27.0

### Minor Changes

- Release the coordinated baukit 0.27.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.27.0
  - @baukit/ui-tokens@0.27.0

## 0.26.7

### Patch Changes

- Release the coordinated baukit 0.26.7 train.
- Updated dependencies
  - @baukit/a11y-core@0.26.7
  - @baukit/ui-tokens@0.26.7

## 0.26.6

### Patch Changes

- Release the coordinated baukit 0.26.6 train.
- Updated dependencies
  - @baukit/a11y-core@0.26.6
  - @baukit/ui-tokens@0.26.6

## 0.26.5

### Patch Changes

- Release the coordinated baukit 0.26.5 train.
- Updated dependencies
  - @baukit/a11y-core@0.26.5
  - @baukit/ui-tokens@0.26.5

## 0.26.4

### Patch Changes

- Release the coordinated baukit 0.26.4 train.
- Updated dependencies
  - @baukit/a11y-core@0.26.4
  - @baukit/ui-tokens@0.26.4

## 0.26.3

### Patch Changes

- Release the coordinated baukit 0.26.3 train.
- Updated dependencies
  - @baukit/a11y-core@0.26.3
  - @baukit/ui-tokens@0.26.3

## 0.26.2

### Patch Changes

- Release the coordinated baukit 0.26.2 train.
- Updated dependencies
  - @baukit/a11y-core@0.26.2
  - @baukit/ui-tokens@0.26.2

## 0.26.1

### Patch Changes

- Release the coordinated baukit 0.26.1 train.
- Updated dependencies
  - @baukit/a11y-core@0.26.1
  - @baukit/ui-tokens@0.26.1

## 0.26.0

### Minor Changes

- Release the coordinated baukit 0.26.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.26.0
  - @baukit/ui-tokens@0.26.0

## 0.25.2

### Patch Changes

- Release the coordinated baukit 0.25.2 train.
- Updated dependencies
  - @baukit/a11y-core@0.25.2
  - @baukit/ui-tokens@0.25.2

## 0.25.1

### Patch Changes

- Release the coordinated baukit 0.25.1 train.
- Updated dependencies
  - @baukit/a11y-core@0.25.1
  - @baukit/ui-tokens@0.25.1

## 0.25.0

### Minor Changes

- Release the coordinated baukit 0.25.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.25.0
  - @baukit/ui-tokens@0.25.0

## 0.24.0

### Minor Changes

- Release the coordinated baukit 0.24.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.24.0
  - @baukit/ui-tokens@0.24.0

## 0.23.0

### Minor Changes

- Release the coordinated baukit 0.23.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.23.0
  - @baukit/ui-tokens@0.23.0

## 0.22.0

### Minor Changes

- Release the coordinated baukit 0.22.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.22.0
  - @baukit/ui-tokens@0.22.0

## 0.21.0

### Minor Changes

- Release the coordinated baukit 0.21.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.21.0
  - @baukit/ui-tokens@0.21.0

## 0.20.0

### Minor Changes

- Release the coordinated baukit 0.20.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.20.0
  - @baukit/ui-tokens@0.20.0

## 0.19.2

### Patch Changes

- Release the coordinated baukit 0.19.2 train.
- Updated dependencies
  - @baukit/a11y-core@0.19.2
  - @baukit/ui-tokens@0.19.2

## 0.19.1

### Patch Changes

- Release the coordinated baukit 0.19.1 train.
- Updated dependencies
  - @baukit/a11y-core@0.19.1
  - @baukit/ui-tokens@0.19.1

## 0.19.0

### Minor Changes

- Release the coordinated baukit 0.19.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.19.0
  - @baukit/ui-tokens@0.19.0

## 0.18.3

### Patch Changes

- Release the coordinated baukit 0.18.3 train.
- Updated dependencies
  - @baukit/a11y-core@0.18.3
  - @baukit/ui-tokens@0.18.3

## 0.18.2

### Patch Changes

- Release the coordinated baukit 0.18.2 train.
- Updated dependencies
  - @baukit/a11y-core@0.18.2
  - @baukit/ui-tokens@0.18.2

## 0.18.1

### Patch Changes

- Release the coordinated baukit 0.18.1 train.
- Updated dependencies
  - @baukit/a11y-core@0.18.1
  - @baukit/ui-tokens@0.18.1

## 0.18.0

### Minor Changes

- Release the coordinated baukit 0.18.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.18.0
  - @baukit/ui-tokens@0.18.0

## 0.17.1

### Patch Changes

- Release the coordinated baukit 0.17.1 train.
- Updated dependencies
  - @baukit/a11y-core@0.17.1
  - @baukit/ui-tokens@0.17.1

## 0.17.0

### Minor Changes

- Release the coordinated baukit 0.17.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.17.0
  - @baukit/ui-tokens@0.17.0

## 0.16.0

### Minor Changes

- Release the coordinated baukit 0.16.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.16.0
  - @baukit/ui-tokens@0.16.0

## 0.15.0

### Minor Changes

- Release the coordinated baukit 0.15.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.15.0
  - @baukit/ui-tokens@0.15.0

## 0.14.1

### Patch Changes

- Release the coordinated baukit 0.14.1 train.
- Updated dependencies
  - @baukit/a11y-core@0.14.1
  - @baukit/ui-tokens@0.14.1

## 0.14.0

### Minor Changes

- Release the coordinated baukit 0.14.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.14.0
  - @baukit/ui-tokens@0.14.0

## 0.13.0

### Minor Changes

- Release the coordinated baukit 0.13.0 train.

### Patch Changes

- Updated dependencies [096ff16]
- Updated dependencies
  - @baukit/a11y-core@0.13.0
  - @baukit/ui-tokens@0.13.0

## 0.12.2

### Patch Changes

- Release the coordinated baukit 0.12.2 train.
- Updated dependencies
  - @baukit/a11y-core@0.12.2
  - @baukit/ui-tokens@0.12.2

## 0.12.1

### Patch Changes

- Release the coordinated baukit 0.12.1 train.
- Updated dependencies
  - @baukit/a11y-core@0.12.1
  - @baukit/ui-tokens@0.12.1

## 0.12.0

### Minor Changes

- Release the coordinated baukit 0.12.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.12.0
  - @baukit/ui-tokens@0.12.0

## 0.11.3

- Pad the native profile menu and section picker modal by the safe-area
  insets, so the sheet clears edge-to-edge system bars on Android.
  `SectionPicker` accepts optional `insets`.
- Add `NavigationTypography.activeFontFamily` for selected native entries.

### Patch Changes

- Release the coordinated baukit 0.11.3 train.
- Updated dependencies
  - @baukit/a11y-core@0.11.3
  - @baukit/ui-tokens@0.11.3

## 0.11.2

- Show the native navigation focus ring on web only for keyboard focus
  (`:focus-visible`), not after a pointer click.

### Patch Changes

- Release the coordinated baukit 0.11.2 train.
- Updated dependencies
  - @baukit/a11y-core@0.11.2
  - @baukit/ui-tokens@0.11.2

## 0.11.1

### Patch Changes

- Release the coordinated baukit 0.11.1 train.
- Updated dependencies
  - @baukit/a11y-core@0.11.1
  - @baukit/ui-tokens@0.11.1

## 0.11.0

### Minor Changes

- Release the coordinated baukit 0.11.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.11.0
  - @baukit/ui-tokens@0.11.0

## 0.10.32

### Patch Changes

- Release the coordinated baukit 0.10.32 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.32
  - @baukit/ui-tokens@0.10.32

## 0.10.31

### Patch Changes

- Release the coordinated baukit 0.10.31 train.

## 0.10.30

### Patch Changes

- Release the coordinated baukit 0.10.30 train.

## 0.10.29

- Allow six main navigation items plus an optional profile. Keep long labels
  inside compact web targets with ellipsis at 320 CSS pixels.

### Patch Changes

- Release the coordinated baukit 0.10.29 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.29
  - @baukit/ui-tokens@0.10.29

## 0.10.28

### Patch Changes

- Release the coordinated baukit 0.10.28 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.28
  - @baukit/ui-tokens@0.10.28

## 0.10.27

### Patch Changes

- Release the coordinated baukit 0.10.27 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.27
  - @baukit/ui-tokens@0.10.27

## 0.10.26

### Patch Changes

- Release the coordinated baukit 0.10.26 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.26
  - @baukit/ui-tokens@0.10.26

## 0.10.25

### Patch Changes

- Release the coordinated baukit 0.10.25 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.25
  - @baukit/ui-tokens@0.10.25

## 0.10.24

### Patch Changes

- Release the coordinated baukit 0.10.24 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.24
  - @baukit/ui-tokens@0.10.24

## 0.10.23

### Patch Changes

- Release the coordinated baukit 0.10.23 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.23
  - @baukit/ui-tokens@0.10.23

## 0.10.22

### Patch Changes

- Release the coordinated baukit 0.10.22 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.22
  - @baukit/ui-tokens@0.10.22

## 0.10.21

### Patch Changes

- Release the coordinated baukit 0.10.21 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.21
  - @baukit/ui-tokens@0.10.21

## 0.10.20

### Patch Changes

- Release the coordinated baukit 0.10.20 train.
- Updated dependencies
  - @baukit/a11y-core@0.11.0
  - @baukit/ui-tokens@0.10.20

## 0.10.19

### Patch Changes

- Release the coordinated baukit 0.10.19 train.
- Updated dependencies
  - @baukit/a11y-core@0.11.0
  - @baukit/ui-tokens@0.10.19

## 0.10.18

### Patch Changes

- Release the coordinated baukit 0.10.18 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.18
  - @baukit/ui-tokens@0.10.18

## 0.10.17

### Patch Changes

- Release the coordinated baukit 0.10.17 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.17
  - @baukit/ui-tokens@0.10.17

## 0.10.16

### Patch Changes

- Release the coordinated baukit 0.10.16 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.16
  - @baukit/ui-tokens@0.10.16

## 0.10.15

### Patch Changes

- Release the coordinated baukit 0.10.15 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.15
  - @baukit/ui-tokens@0.10.15

## 0.10.14

- Add opt-in `SectionPicker replace` on web and native. Pass replacement options to `onNavigate` and web `renderLink` without adding a DOM attribute. Keep history pushes by default.

### Patch Changes

- Release the coordinated baukit 0.10.14 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.14
  - @baukit/ui-tokens@0.10.14

## 0.10.13

### Patch Changes

- Release the coordinated baukit 0.10.13 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.13
  - @baukit/ui-tokens@0.10.13

## 0.10.12

### Patch Changes

- Release the coordinated baukit 0.10.12 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.12
  - @baukit/ui-tokens@0.10.12

## 0.10.11

### Patch Changes

- Release the coordinated baukit 0.10.11 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.11
  - @baukit/ui-tokens@0.10.11

## 0.10.10

### Patch Changes

- Release the coordinated baukit 0.10.10 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.10
  - @baukit/ui-tokens@0.10.10

## 0.10.9

### Patch Changes

- Release the coordinated baukit 0.10.9 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.9
  - @baukit/ui-tokens@0.10.9

## 0.10.8

### Patch Changes

- Release the coordinated baukit 0.10.8 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.8
  - @baukit/ui-tokens@0.10.8

## 0.10.7

### Patch Changes

- Release the coordinated baukit 0.10.7 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.7
  - @baukit/ui-tokens@0.10.7

## 0.10.6

### Patch Changes

- Release the coordinated baukit 0.10.6 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.6
  - @baukit/ui-tokens@0.10.6

## 0.10.5

### Patch Changes

- Release the coordinated baukit 0.10.5 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.5
  - @baukit/ui-tokens@0.10.5

## 0.10.4

### Patch Changes

- Release the coordinated baukit 0.10.4 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.4
  - @baukit/ui-tokens@0.10.4

## 0.10.3

### Patch Changes

- Release the coordinated baukit 0.10.3 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.3
  - @baukit/ui-tokens@0.10.3

## 0.10.2

### Patch Changes

- Release the coordinated baukit 0.10.2 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.2
  - @baukit/ui-tokens@0.10.2

## 0.10.1

### Patch Changes

- Release the coordinated baukit 0.10.1 train.
- Updated dependencies
  - @baukit/a11y-core@0.10.1
  - @baukit/ui-tokens@0.10.1

## 0.10.0

- Remove web menus before restoring focus and calling menu actions or navigation callbacks.

- Move shipped notes out of Unreleased into their release sections.

### Minor Changes

- Release the coordinated baukit 0.10.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.10.0
  - @baukit/ui-tokens@0.10.0

## 0.9.0

### Minor Changes

- Release the coordinated baukit 0.9.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.9.0
  - @baukit/ui-tokens@0.9.0

## 0.8.0

- Run native menu callbacks after dismissal. Products can pass navigation and sign-out callbacks directly.
- Add a danger tone for menu entries, with semantic token colors on web and native.
- Require localized visible Close controls in web profile and section menus. Keep Close visible while long menus scroll.
- Add brand and accessory render slots for rails and compact bars. Report compact height with slots for content spacing.
- Wrap long web slot and menu labels within their containers.

### Minor Changes

- Release the coordinated baukit 0.8.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.8.0
  - @baukit/ui-tokens@0.8.0

## 0.7.4

- Fill the compact viewport and allow horizontal scrolling when items overflow. Reveal the selected item after route changes. Keep decorative initials inside their fixed avatar circle at enlarged font scales.
- Give compact icons and avatars the same box height so their labels align at every font scale.
- Apply the body font to standalone web section pickers.
- Derive compact native bar height from the avatar, icon, label line height, spacing, padding and borders. Size compact icon containers from the same dimensions so Android font padding cannot squeeze labels. Keep rendered height and reserved height aligned at normal and enlarged font scales.

### Patch Changes

- Release the coordinated baukit 0.7.4 train.
- Updated dependencies
  - @baukit/a11y-core@0.7.4
  - @baukit/ui-tokens@0.7.4

## 0.7.3

- Reserve compact native bar height for enlarged text and safe areas. Expose `getNavigationBarHeight` and `useNavigationBarHeight` for content padding.
- Select the visible parent for keyboard entry when the active child is hidden.
- Publish a CSS declaration so side-effect imports type-check without product declarations. Document the Android 48 dp target minimum.
- Add `renderAvatar` for product profile glyphs and frames on web and native. Keep profile labels, subtitles and menu focus.
- Publish the TypeScript sources referenced by JavaScript and declaration maps. Check source paths in the packed archive.
- Add optional profile subtitles on web and native rails and menus. Include the subtitle in the profile button label.
- Add optional native font family, sizes, weights, line height and letter spacing. Apply them to navigation labels, menus and section pickers.

### Patch Changes

- Release the coordinated baukit 0.7.3 train.
- Updated dependencies
  - @baukit/a11y-core@0.7.3
  - @baukit/ui-tokens@0.7.3

## 0.7.2

- Present native menus in a Modal on web so compact navigation cannot clip them. Bound popups to the viewport.
- Move native accessibility focus after Modal presentation. Hide background navigation from screen readers while the menu is open.
- Start section picker keyboard focus on its selected child.
- Require product labels for navigation, collapse, expand, and native menu Close controls. Remove English defaults.
- Give every native target a 48 dp minimum on Android and 44 pt on iOS.
- Expose native picker and profile menu selection state and highlight the current entry.
- Ignore query strings and hashes when matching routes, unless an entry supplies `matches`.
- Select one most-specific profile menu entry and accept custom `matches` callbacks.
- Bound compact bar labels to their buttons and ellipsize long text at narrow widths.

### Patch Changes

- Release the coordinated baukit 0.7.2 train.
- Updated dependencies
  - @baukit/a11y-core@0.7.2
  - @baukit/ui-tokens@0.7.2

## 0.7.1

- Draw web focus rings 2 pixels outside controls. Reserve room for rings in collapsed rails and compact bars. Bound section menus above the bottom bar and scroll long sections inside the menu.
- Resolve lazy native modules during test setup so cold compilation stays outside each render test's timer.

### Patch Changes

- Release the coordinated baukit 0.7.1 train.
- Updated dependencies
  - @baukit/a11y-core@0.7.1
  - @baukit/ui-tokens@0.7.1

## 0.7.0

- Add shared navigation models, route matching and compact section rotation.
- Add collapsible React DOM and React Native rails, bottom bars, profile menus
  and section pickers.
- Add keyboard, native and real-browser conformance tests.

### Minor Changes

- Release the coordinated baukit 0.7.0 train.

### Patch Changes

- Updated dependencies
  - @baukit/a11y-core@0.7.0
  - @baukit/ui-tokens@0.7.0
