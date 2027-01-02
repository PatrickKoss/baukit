# @baukit/a11y-core

## Unreleased

## 0.56.0

### Added

- `@baukit/a11y-core/native` exports `Dialog`, one dialog for iOS, Android and the browser. On iOS the next dialog waits until the closing one is off the screen, and a `nested` question is a view inside the open dialog, so both can close together. Opening a dialog beside one that stays open throws an error that names the fix.

### Minor Changes

- Release the coordinated baukit 0.56.0 train.

## 0.55.0

### Added

- `@baukit/a11y-core/native` exports `KeyboardGroup` and `KeyboardAwareScrollView`, which keep a text field and its button above the keyboard even while the field grows. After a scroll by hand, the first typed character shows both again.

### Fixed

- A dialog with its own `KeyboardAwareView` no longer scrolls the page behind it.
- An overlay on the web is usable when its container was in the page, for example as a closed React Native `Modal`, before another overlay opened. Before, the earlier overlay kept it `inert`, so nobody could answer or close it. If you combine `useInert` and `useFocusTrap` yourself, call `useInert` first.

### Minor Changes

- Release the coordinated baukit 0.55.0 train.

## 0.54.0

### Added

- `@baukit/a11y-core/native` exports `SwitchRow`, a setting row with role `switch` that is at least 44 points high (48 on Android). Screen readers see one control with label, state, disabled, busy and an optional hint.

### Minor Changes

- Release the coordinated baukit 0.54.0 train.

## 0.53.0

### Minor Changes

- Release the coordinated baukit 0.53.0 train.

## 0.52.0

### Added

- `@baukit/a11y-core/native` has `KeyboardAwareView`, `keyboardAwareScrollProps` and `useKeyboardOpen`. They keep text fields and buttons of native pages, modals and dialogs above the open keyboard and scroll to the focused field.

### Fixed

- `useFocusTrap` and `useOverlayA11y` bring focus back into the topmost open overlay when it falls to
  the document body, for example because a save button disables itself during a request or a new
  `key` replaces it. Before, Escape and Tab did nothing there. Focus returns to the same element once
  it is enabled again. Until then the container holds it, and a container without a `tabindex` gets
  `tabindex="-1"`.
- `useRovingMenu` moves focus off a removed item before the overlay around it reacts.
- On Android and iOS `useRovingMenu` gives every enabled item `tabIndex: 0`, and `useRovingRadioGroup` every option.
  Before, all but one had `-1`. React Native on Android turns that into a view that is not clickable, so a
  switch or a keyboard could not press it. The web keeps its single tab stop.
- Two `announce()` calls in a row both reach the screen reader. Before, the second one replaced the first in
  the live region of the web, and on iOS it interrupted the first. On the web each message is an element of
  its own that is removed after 7 seconds, and the region has `aria-atomic="false"`. Native calls
  `announceForAccessibilityWithOptions` with `queue: true`, and `announceForAccessibility` for
  `assertive: true`. Change the mock in tests of your own.
- The first `announce()` of a page on the web reaches the screen reader. Before, the region and its text
  arrived together, and Chromium on Windows reports no change for a new polite region. The first message now
  follows its region after 0.4 seconds. A test that reads the region after the first message has to wait for it.

### Minor Changes

- Release the coordinated baukit 0.52.0 train.

## 0.51.4

### Patch Changes

- Release the coordinated baukit 0.51.4 train.

## 0.51.3

### Patch Changes

- Release the coordinated baukit 0.51.3 train.

## 0.51.2

### Patch Changes

- Release the coordinated baukit 0.51.2 train.

## 0.51.1

### Patch Changes

- Release the coordinated baukit 0.51.1 train.

## 0.51.0

### Minor Changes

- Release the coordinated baukit 0.51.0 train.

## 0.50.0

### Minor Changes

- Release the coordinated baukit 0.50.0 train.

## 0.49.3

### Patch Changes

- Release the coordinated baukit 0.49.3 train.

## 0.49.2

### Patch Changes

- Release the coordinated baukit 0.49.2 train.

## 0.49.1

### Patch Changes

- Release the coordinated baukit 0.49.1 train.

## 0.49.0

### Minor Changes

- Release the coordinated baukit 0.49.0 train.

## 0.48.0

### Minor Changes

- Release the coordinated baukit 0.48.0 train.

## 0.47.1

### Patch Changes

- Release the coordinated baukit 0.47.1 train.

## 0.47.0

### Minor Changes

- Release the coordinated baukit 0.47.0 train.

## 0.46.0

### Minor Changes

- Release the coordinated baukit 0.46.0 train.

## 0.45.0

### Minor Changes

- Release the coordinated baukit 0.45.0 train.

## 0.44.0

### Minor Changes

- Release the coordinated baukit 0.44.0 train.

## 0.43.2

### Patch Changes

- Release the coordinated baukit 0.43.2 train.

## 0.43.1

### Patch Changes

- Release the coordinated baukit 0.43.1 train.

## 0.43.0

### Minor Changes

- Release the coordinated baukit 0.43.0 train.

## 0.42.0

### Minor Changes

- Release the coordinated baukit 0.42.0 train.

## 0.41.1

### Patch Changes

- Release the coordinated baukit 0.41.1 train.

## 0.41.0

- **Breaking:** for apps that copied `mobile/src/route-heading-focus.ts` from the template, `useRouteHeadingFocus` returns the effect instead of registering it. `useRouteHeadingFocus(headingRef, ready): void` becomes `useFocusEffect(useRouteHeadingFocus(headingRef, ready))`, with `useFocusEffect` from `expo-router`.
- The refs of `useOverlayA11y` accept any host component that `react-native` can focus, so a test needs no cast.
- `useRouteHeadingFocus(headingRef, ready)` moves focus to a heading when an Expo Router route gains focus. Pass its result to `useFocusEffect`.

### Minor Changes

- Release the coordinated baukit 0.41.0 train.

## 0.40.0

### Minor Changes

- Release the coordinated baukit 0.40.0 train.

## 0.39.0

### Minor Changes

- Release the coordinated baukit 0.39.0 train.

## 0.38.0

### Minor Changes

- Release the coordinated baukit 0.38.0 train.

## 0.37.0

### Minor Changes

- Release the coordinated baukit 0.37.0 train.

## 0.36.1

### Patch Changes

- Release the coordinated baukit 0.36.1 train.

## 0.36.0

### Minor Changes

- Release the coordinated baukit 0.36.0 train.

## 0.35.1

### Patch Changes

- Release the coordinated baukit 0.35.1 train.

## 0.35.0

### Minor Changes

- Release the coordinated baukit 0.35.0 train.

## 0.34.1

### Patch Changes

- Release the coordinated baukit 0.34.1 train.

## 0.34.0

### Minor Changes

- Release the coordinated baukit 0.34.0 train.

## 0.33.0

### Minor Changes

- Release the coordinated baukit 0.33.0 train.

## 0.32.0

### Minor Changes

- Release the coordinated baukit 0.32.0 train.

## 0.31.0

### Minor Changes

- Release the coordinated baukit 0.31.0 train.

## 0.30.6

### Patch Changes

- Release the coordinated baukit 0.30.6 train.

## 0.30.5

### Patch Changes

- Release the coordinated baukit 0.30.5 train.

## 0.30.4

### Patch Changes

- Release the coordinated baukit 0.30.4 train.

## 0.30.3

### Patch Changes

- Release the coordinated baukit 0.30.3 train.

## 0.30.2

### Patch Changes

- Release the coordinated baukit 0.30.2 train.

## 0.30.1

### Patch Changes

- Release the coordinated baukit 0.30.1 train.

## 0.30.0

### Minor Changes

- Release the coordinated baukit 0.30.0 train.

## 0.29.0

### Minor Changes

- Release the coordinated baukit 0.29.0 train.

## 0.28.8

### Patch Changes

- Release the coordinated baukit 0.28.8 train.

## 0.28.7

### Patch Changes

- Release the coordinated baukit 0.28.7 train.

## 0.28.6

### Patch Changes

- Release the coordinated baukit 0.28.6 train.

## 0.28.5

### Patch Changes

- Release the coordinated baukit 0.28.5 train.

## 0.28.4

### Patch Changes

- Release the coordinated baukit 0.28.4 train.

## 0.28.3

### Patch Changes

- Release the coordinated baukit 0.28.3 train.

## 0.28.2

### Patch Changes

- Release the coordinated baukit 0.28.2 train.

## 0.28.1

### Patch Changes

- Release the coordinated baukit 0.28.1 train.

## 0.28.0

### Minor Changes

- Release the coordinated baukit 0.28.0 train.

## 0.27.4

### Patch Changes

- Release the coordinated baukit 0.27.4 train.

## 0.27.3

### Patch Changes

- Release the coordinated baukit 0.27.3 train.

## 0.27.2

### Patch Changes

- Release the coordinated baukit 0.27.2 train.

## 0.27.1

### Patch Changes

- Release the coordinated baukit 0.27.1 train.

## 0.27.0

### Minor Changes

- Release the coordinated baukit 0.27.0 train.

## 0.26.7

### Patch Changes

- Release the coordinated baukit 0.26.7 train.

## 0.26.6

### Patch Changes

- Release the coordinated baukit 0.26.6 train.

## 0.26.5

### Patch Changes

- Release the coordinated baukit 0.26.5 train.

## 0.26.4

### Patch Changes

- Release the coordinated baukit 0.26.4 train.

## 0.26.3

### Patch Changes

- Release the coordinated baukit 0.26.3 train.

## 0.26.2

### Patch Changes

- Release the coordinated baukit 0.26.2 train.

## 0.26.1

### Patch Changes

- Release the coordinated baukit 0.26.1 train.

## 0.26.0

### Minor Changes

- Release the coordinated baukit 0.26.0 train.

## 0.25.2

### Patch Changes

- Release the coordinated baukit 0.25.2 train.

## 0.25.1

### Patch Changes

- Release the coordinated baukit 0.25.1 train.

## 0.25.0

### Minor Changes

- Release the coordinated baukit 0.25.0 train.

## 0.24.0

### Minor Changes

- Release the coordinated baukit 0.24.0 train.

## 0.23.0

### Minor Changes

- Release the coordinated baukit 0.23.0 train.

## 0.22.0

### Minor Changes

- Release the coordinated baukit 0.22.0 train.

## 0.21.0

### Minor Changes

- Release the coordinated baukit 0.21.0 train.

## 0.20.0

### Fixed

- `createRouteFocusController` checks the retry deadline after each focus attempt, not before the first one. A renderer stall longer than `focusRetryTimeoutMs` between the route effect and the first animation frame used to end the retry with no attempt, which left focus on the menu trigger instead of the new page heading.

### Changed

- `RouteFocusRuntime` no longer has `setTimeout` and `clearTimeout`. Drop them from custom runtimes.

### Minor Changes

- Release the coordinated baukit 0.20.0 train.

## 0.19.2

### Patch Changes

- Release the coordinated baukit 0.19.2 train.

## 0.19.1

### Patch Changes

- Release the coordinated baukit 0.19.1 train.

## 0.19.0

### Minor Changes

- Release the coordinated baukit 0.19.0 train.

## 0.18.3

### Patch Changes

- Release the coordinated baukit 0.18.3 train.

## 0.18.2

### Patch Changes

- Release the coordinated baukit 0.18.2 train.

## 0.18.1

### Patch Changes

- Release the coordinated baukit 0.18.1 train.

## 0.18.0

### Minor Changes

- Release the coordinated baukit 0.18.0 train.

## 0.17.1

### Patch Changes

- Release the coordinated baukit 0.17.1 train.

## 0.17.0

### Minor Changes

- Release the coordinated baukit 0.17.0 train.

## 0.16.0

### Minor Changes

- Release the coordinated baukit 0.16.0 train.

## 0.15.0

### Minor Changes

- Release the coordinated baukit 0.15.0 train.

## 0.14.1

### Patch Changes

- Release the coordinated baukit 0.14.1 train.

## 0.14.0

### Minor Changes

- Release the coordinated baukit 0.14.0 train.

## 0.13.0

### Minor Changes

- Release the coordinated baukit 0.13.0 train.

### Patch Changes

- 096ff16: `useFocusTrap` no longer throws when the document goes away before its deferred focus restore runs, for example after a Jest test resets `globalThis.document`.

## 0.12.2

### Patch Changes

- Release the coordinated baukit 0.12.2 train.

## 0.12.1

### Patch Changes

- Release the coordinated baukit 0.12.1 train.

## 0.12.0

### Minor Changes

- Release the coordinated baukit 0.12.0 train.

## 0.11.3

### Patch Changes

- Release the coordinated baukit 0.11.3 train.

## 0.11.2

### Patch Changes

- Release the coordinated baukit 0.11.2 train.

## 0.11.1

### Patch Changes

- Release the coordinated baukit 0.11.1 train.

## 0.11.0

### Minor Changes

- Release the coordinated baukit 0.11.0 train.

## 0.10.32

### Patch Changes

- Release the coordinated baukit 0.10.32 train.

## 0.10.31

### Patch Changes

- f8c3af4: Keep the original overlay opener across StrictMode effect replays and focus ref changes so closing
  the overlay restores focus to its trigger. Capture a new opener for each separate opening.
- Release the coordinated baukit 0.10.31 train.

## 0.10.30

### Patch Changes

- 95087b9: Keep focus moved outside a closing overlay and avoid disconnected openers. Add `restoreFocus` and
  `returnFocus` callbacks to `useFocusTrap` and `useOverlayA11y` for opting out or choosing a fallback.
- Release the coordinated baukit 0.10.30 train.

## 0.10.29

### Patch Changes

- Release the coordinated baukit 0.10.29 train.

## 0.10.28

### Patch Changes

- Release the coordinated baukit 0.10.28 train.

## 0.10.27

### Patch Changes

- Release the coordinated baukit 0.10.27 train.

## 0.10.26

### Patch Changes

- Release the coordinated baukit 0.10.26 train.

## 0.10.25

### Patch Changes

- Release the coordinated baukit 0.10.25 train.

## 0.10.24

### Patch Changes

- Release the coordinated baukit 0.10.24 train.

## 0.10.23

### Patch Changes

- Release the coordinated baukit 0.10.23 train.

## 0.10.22

### Patch Changes

- Release the coordinated baukit 0.10.22 train.

## 0.10.21

### Patch Changes

- Release the coordinated baukit 0.10.21 train.

## 0.10.20

### Patch Changes

- Release the coordinated baukit 0.10.20 train.

## 0.10.19

### Patch Changes

- Release the coordinated baukit 0.10.19 train.

## 0.10.18

### Patch Changes

- Release the coordinated baukit 0.10.18 train.

## 0.10.17

### Patch Changes

- Release the coordinated baukit 0.10.17 train.

## 0.10.16

### Patch Changes

- Release the coordinated baukit 0.10.16 train.

## 0.10.15

### Patch Changes

- Release the coordinated baukit 0.10.15 train.

## 0.10.14

### Patch Changes

- Release the coordinated baukit 0.10.14 train.

## 0.10.13

### Patch Changes

- Release the coordinated baukit 0.10.13 train.

## 0.10.12

### Patch Changes

- Release the coordinated baukit 0.10.12 train.

## 0.10.11

### Patch Changes

- Release the coordinated baukit 0.10.11 train.

## 0.10.10

### Patch Changes

- Release the coordinated baukit 0.10.10 train.

## 0.10.9

### Patch Changes

- Release the coordinated baukit 0.10.9 train.

## 0.10.8

### Patch Changes

- Release the coordinated baukit 0.10.8 train.

## 0.10.7

### Patch Changes

- Release the coordinated baukit 0.10.7 train.

## 0.10.6

### Patch Changes

- Release the coordinated baukit 0.10.6 train.

## 0.10.5

### Patch Changes

- Release the coordinated baukit 0.10.5 train.

## 0.10.4

### Patch Changes

- Release the coordinated baukit 0.10.4 train.

## 0.10.3

### Patch Changes

- Release the coordinated baukit 0.10.3 train.

## 0.10.2

### Patch Changes

- Release the coordinated baukit 0.10.2 train.

## 0.10.1

### Patch Changes

- Release the coordinated baukit 0.10.1 train.

## 0.10.0

- Move shipped notes out of Unreleased into their release sections.

### Minor Changes

- Release the coordinated baukit 0.10.0 train.

## 0.9.0

### Minor Changes

- Release the coordinated baukit 0.9.0 train.

## 0.8.0

### Minor Changes

- Release the coordinated baukit 0.8.0 train.

## 0.7.4

### Patch Changes

- Release the coordinated baukit 0.7.4 train.

## 0.7.3

- Publish the TypeScript sources referenced by JavaScript and declaration maps. Check source paths in the packed archive.

### Patch Changes

- Release the coordinated baukit 0.7.3 train.

## 0.7.2

### Patch Changes

- Release the coordinated baukit 0.7.2 train.

## 0.7.1

### Patch Changes

- Release the coordinated baukit 0.7.1 train.

## 0.7.0

### Minor Changes

- Release the coordinated baukit 0.7.0 train.

## 0.6.0

### Minor Changes

- be675db: Raised peer floors to the versions Baukit now tests against. `@baukit/ui-tokens` takes ESLint 10 (`eslint ^10.11.0`), so products can leave ESLint 9. The Expo SDK 57 peers are `react-native ^0.86.3`, `expo-auth-session ^57.0.13`, `expo-secure-store ^57.0.4`, `expo-web-browser ^57.0.3`, `expo-sqlite ^57.0.3`, `expo-notifications ^57.0.21`, and `expo-network ^57.0.2`. `@baukit/data-contracts-dexie` needs `dexie ^4.4.6`.
- Release the coordinated baukit 0.6.0 train.

## 0.5.2

### Patch Changes

- 91d4641: `@baukit/a11y-core/web` exports `announce(message, { assertive, liveRegionId })`, `AnnounceOptions`, and `DEFAULT_LIVE_REGION_ID`, so a plain React web app can speak outcomes through a visually hidden ARIA live region without React Native in its dependency tree. The call shape and the region match the root export, which now delegates to the same web module on React Native Web.
- Release the coordinated baukit 0.5.2 train.

## 0.5.1

### Patch Changes

- 5a29c63: `@baukit/a11y-core/web` exports `useReducedMotion`, `useReducedMotionPreference`, and `ReducedMotionPreference`. The web versions use `matchMedia` and `useSyncExternalStore` and never import `react-native`, so a plain React web app can use them. They return the same shapes as the root hooks. During server rendering and hydration `useReducedMotionPreference` reports `{ reducedMotion: false, resolved: false }`. The root entry's hooks are unchanged.
- Release the coordinated baukit 0.5.1 train.

## 0.5.0

### Minor Changes

- 868b67e: Add headless menu navigation. `useRovingMenu({ active, options })` gives an action menu one tab stop on an enabled item, arrow-key movement that skips disabled items and wraps, and Home and End. It returns `itemProps(index)`, `activeIndex`, and a stable `initialFocusRef` to pass to `useOverlayA11y`, which keeps Escape, Tab containment, and focus restoration. With no enabled item there is no item tab stop and the overlay focuses its first focusable control. When the active item is removed or disabled while open, the tab stop moves to the item now at that position, or back to the initial item; focus follows if it fell to the document body. Keys from hosts nested inside an item are ignored. The pure `nextEnabledMenuIndex(key, currentIndex, options)` is exported for container-level key handlers. Both are available from the package root and from `@baukit/a11y-core/web`.

  `useOverlayA11y` now accepts any `HostRef` as `initialFocusRef`, matching `useFocusTrap`. Existing `RefObject<View | null>` values still type-check.

  No breaking changes.

- 8d268e1: Add a `default` export condition next to `import` on every export except the ESM-only `./vitest` subpaths. Jest and other CommonJS-condition resolvers now find `@baukit/*` without a `moduleNameMapper`. Each package's `test` script packs the package and resolves every export under `require` conditions from the archive.
- f249d7c: Add `focusAccessibilityElement(ref)` to the package root. On native it resolves the view tag with `findNodeHandle` and calls `AccessibilityInfo.setAccessibilityFocus`. On web it focuses the element with `preventScroll`. It returns false when there is nothing to focus. `useOverlayA11y` now shares its view tag lookup.

  The mobile template's `useRouteHeadingFocus` now moves native screen-reader focus to the route heading one frame after the route gains focus. It previously did nothing on native.

  No breaking changes.

- Release the coordinated baukit 0.5.0 train.

## 0.4.0

### Minor Changes

- Release the coordinated baukit 0.4.0 train.

## 0.3.0

### Minor Changes

- Release the coordinated baukit 0.3.0 train.

## 0.2.1

### Patch Changes

- Release the coordinated baukit 0.2.1 train.

## 0.2.0

### Minor Changes

- Add route-heading focus recovery for client-side navigation.
- Expose reduced-motion readiness so applications can avoid rendering before
  the user's motion preference is known.

## 0.1.2

### Patch Changes

- Release the coordinated baukit 0.1.2 train.

## 0.1.1

### Patch Changes

- Release the coordinated baukit 0.1.1 train.

## 0.1.0

### Minor Changes

- First public release of `@baukit/a11y-core`.
