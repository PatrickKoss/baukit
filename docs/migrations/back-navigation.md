# Back navigation

## Every web app

`browserNavigation()` decides with the Navigation API instead of `history.length > 1`. Back no longer
leaves the app for the site that linked to it.

1. A test that passes its own window to `browserNavigation` replaces `history: { length: 2 }` with
   `navigation: { canGoBack: true }`.
2. jsdom has no Navigation API, so a component test sees the fallback. Set
   `window.navigation` in the test that expects `history.back()`.
3. An app that calls `history.pushState` itself calls `startScrollHistory()` from `@baukit/navigation`
   before the first render. Remove its own `scrollTo` calls on a route change.
4. Copy `web/e2e/navigation-back.json` and `web/e2e/tests/qa-back.spec.ts` from a generated product.
   Replace the rows with visits of your app.

## Every Expo Router app

1. Add `backBehavior="fullHistory"` and `UNSTABLE_router={fullTabHistory}` to each `Tabs`. Import
   `fullTabHistory` from `@baukit/navigation/expo-router`. Set another `backBehavior` where a section
   has a fixed parent, and leave `UNSTABLE_router` out there.
2. Call `useWebHistorySnapshot()` in the root layout, below the providers. Delete a copy of this hook
   and a build step that replaces Expo Router's `createMemoryHistory`. Expo Router 57.0.31 handles
   browser Back itself.
   A test that mocks `expo-router` and renders the root layout also mocks
   `@baukit/navigation/expo-router`: `() => ({ useWebHistorySnapshot: jest.fn() })`.
3. Replace `router.back()` and your own wrapper around `backOrReplace` with `useGoBack(parent)`.
4. Pass the argument of `tabBar` to your navigation component and call `pressSection(tabs, name)` for
   another section. Copy `mobile/src/navigation-shell.tsx` for an example.
5. Move each `Tabs.Screen` with a parameter in its name and `href: null` into a `Stack` inside its
   section: `library/_layout.tsx` with `index.tsx` and `[id].tsx`. Export
   `unstable_settings = { initialRouteName: 'index' }` from that layout.
6. Copy `mobile/.maestro/navigation-back.json`, `mobile/scripts/back-flow.mjs`, its test and
   `mobile/src/navigation-back.test.tsx`. In `package.json`, add the `back-flow` script, its `--check` call to
   `typecheck` and `scripts/back-flow.test.mjs` to `test:scripts`. Then write your rows and run `pnpm run back-flow`.

`mobileApp` turns on `baukit/no-bare-router-back`, `baukit/no-hidden-parameter-tab` and
`baukit/tabs-back-behavior`. They report what is left of steps 1, 3 and 5.
