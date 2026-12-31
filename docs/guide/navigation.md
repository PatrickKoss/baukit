# Build navigation with `@baukit/navigation`

This page is the navigation recipe for generated web and mobile apps. Use `@baukit/navigation` for primary navigation and section pickers. Products supply routes, icons, copy and tokens. The shared package keeps the rules below.

## Measurable rules

- Give each target an effective hit area of at least 44 by 44 CSS pixels on web and 44 by 44 points on iOS and 48 by 48 dp on Android.
- Show a visible keyboard focus indicator and a separate selected state. On web, set `aria-current="page"` on the active route. On native, expose the selected state through the accessibility API.
- Pair every icon with an accessible label. Hide decorative icons when adjacent text already supplies the label.
- Use a compact bottom bar below 1024 CSS pixels and a wide rail at 1024 CSS pixels and above. Keep destination order and labels stable across the boundary.
- Reserve layout space for fixed navigation. Content, actions, focused controls, and scrollbars must not overlap it. Include safe-area insets in both fixed navigation and content padding.

## Web links

Render destinations as anchors with real `href` values. Router code may intercept an unmodified primary-button click. Leave Ctrl-click, Command-click, Shift-click, Alt-click, and middle-click to the browser.

A plain `<a href="/settings">` loads the whole document again and drops the app's state. `baukit/no-reloading-link` reports it in web apps. Use the router's link component, or `AppLink` from the template with sign-in. Give a link that reloads on purpose a lint suppression with the reason, and list its path in `reloadingLinks` of `e2e/qa.config.ts`.

A route change closes an open overlay. `AccessibleDialog` in the template listens for `popstate`.

## Routes

`AppRoute` in `src/routes.ts` is the type of every link in the navigation. In the mobile app it comes from the files in `app/`. `pnpm run typecheck` generates it first, so a link to a missing screen fails there.

Pass each route that comes from outside the app through `parseAppRoute`. That covers notification taps, `returnTo` after sign-in and stored return paths. It returns a listed route or `null`, and `null` opens nothing.

Add every screen that a deep link opens to `LINKABLE_ROUTES`. Without an entry, a link that starts the app opens the start screen once the user is signed in, and nothing reports it.

For each entry with a placeholder, `ROUTE_STORAGE` in `mobile/src/routes.ts` says whether the app may store the route
while it waits for the sign-in. The typecheck fails without a decision:

```ts
const ROUTE_STORAGE: RouteStorage<(typeof LINKABLE_ROUTES)[number]> = {
  '/items/[id]': 'stored',
  '/invite/[token]': 'memory',
};
```

Choose `memory` when the path holds a secret, such as the code of an invitation. The app then stores nothing of the
route, neither path nor query nor fragment, also when a link writes it in another case or encoding. The native app opens
it after the sign-in as long as the process lives. When Android ends the process, and in the web build after the page
load of the sign-in, the start screen opens and the person taps the link again. In the web build, don't write such a
route into `returnTo` yourself, because the address then shows it.

### A page with a one-time code that opens after the sign-in

With OIDC sign-in, the web app and the web build of the mobile app can open such a page again. The route names the
address that shows the page without its code:

```ts
const ROUTE_STORAGE: RouteStorage<(typeof LINKABLE_ROUTES)[number]> = {
  '/items/[id]': 'stored',
  '/invite/[token]': { memory: true, opensAt: '/invite' },
};
```

1. Add the address in `opensAt` to `LINKABLE_ROUTES` and as a screen, here `app/(tabs)/invite/index.tsx`.
2. Read the code with `useHeldParams` in that screen. `[token]` arrives as `token`. In the screen with the code in its
   address, the parameter of the address goes first, so both screens can share one component.
3. Show a text that asks for the link again when there is no code. That is the case after a reload.
4. Redeem the code only after a press. A page load must not redeem it.

```tsx
const { token: own } = useLocalSearchParams<{ token?: string }>();
const held = useHeldParams('/invite/[token]');
const token = own ?? held?.['token'];
```

When the person signs in from the page, the browser sends the route to `POST /auth/session/return`. The backend
encrypts it into an `HttpOnly` cookie for 30 minutes with a random key that only the tab has. After the sign-in the
backend returns the route, and the page keeps the code in memory. The code is never in `sessionStorage`, in
`localStorage` or in an address that the app builds. If the backend doesn't answer within 2 seconds, the sign-in goes on
and the start page opens.

- Only a page that somebody opened signed out comes back. A page on which the session expired does not.
- With sign-ins in two tabs, the last one keeps its page. The other tab opens the start page.
- After a cancel at the provider, a new sign-in from the start page of the same tab still opens the page. A sign-in
  from another page forgets it.
- Clerk and WorkOS don't hold a page. There the start page opens, as with plain `'memory'`.
- The native app also opens such a page at `opensAt` after a sign-in.

The web app declares a code in the query with `SIGN_IN_SECRETS` in `web/src/routes.ts`, because every page of the
template is `/`:

```ts
const SIGN_IN_SECRETS = { '/': ['invite'] } as const satisfies RouteQuery<(typeof STATIC_ROUTES)[number]>;
```

`/?invite=CODE&item=1` then opens as `/?item=1`, and `useHeldParams('/')` returns `invite`. The mobile app has
the same list in `mobile/src/routes.ts`. A name in both `SIGN_IN_QUERY` and `SIGN_IN_SECRETS` fails the typecheck. A held
page keeps only parameters that one of the two lists names.

### Links while nobody is signed in

The native app keeps a link that arrives while nobody is signed in and opens it after the next sign-in, once. It
drops the link when a session ends, and when the user goes to another screen that needs no session.
When Android ends the process during the sign-in, the user signs in again and the link still opens. For that the app
keeps the route, without its query and fragment, in the secure storage of the device for 30 minutes. It keeps no
`memory` route.

A page that works signed out and has parameters, such as an invitation with a code, belongs to the first account that
signs in while it is open. `pageOfOneAccount` in `mobile/src/page-of-one-account.tsx` closes it when that session ends
or another account follows, so nobody else sees the code. If the page has a button to use another account, call
`router.navigate` with the page and its parameters after `signOut` has resolved. Put such a page into
`LINKABLE_ROUTES`. `delete-profile` stays open, because it shows the result after the account has ended.

If your API knows which page a person has to see next, such as an invitation that waits for them, ask it in a
`useFocusEffect` of the start screen with the token of the account, and call `router.replace` with the answer. Ignore
the answer in the cleanup of the effect, so that a link or `returnTo` goes first and the next account gets nothing. The
API has to forget the page once it has opened, or it opens at each visit to the start screen.
`mobile/src/memory-route.test.tsx` shows it.

The web build of the mobile app does the same across the page load of the sign-in. It also returns to the page on
which the session expired. It keeps the page in `sessionStorage`, without the fragment and without the query,
because a query can hold a one-time code. After an expiry nobody knows who signs in next, so another account also
lands on that page, with its own data. A page that works signed out and has parameters is the exception. It closes, and
the next sign-in opens the start screen.

A page that needs a query parameter after the sign-in names it in `SIGN_IN_QUERY` in `mobile/src/routes.ts`:

```ts
const SIGN_IN_QUERY = {
  '/reports': ['reportId'],
  '/items/[id]': ['tab'],
} as const satisfies RouteQuery<(typeof LINKABLE_ROUTES)[number]>;
```

This applies to an opened link, to the page of an expired session and to every `returnTo`. A parameter without an
entry is gone after the sign-in, and nothing reports it. Name no parameter that holds a secret, because `sessionStorage`
keeps it until the sign-in ends. Put a secret into `SIGN_IN_SECRETS` instead. A plain `'memory'` route keeps none. The
native app reads the lists only for a page with a one-time code. For any other link it keeps the whole query in memory
and never stores it.

The web app does the same for the page on which the user presses the sign-in button. Its `SIGN_IN_QUERY` is in
`web/src/routes.ts` and starts with `'/': ['page', 'item']`, because every page of the template is `/` with a query. Take
`signIn` from `useSignInReturn` in `web/src/sign-in-return.ts` for each sign-in button. A sign-in that the user stops
also leads back to that page.

With sign-in, `mobile/index.ts` is the entry of the web build. It takes the provider's `code` and `state` out of the
address before Expo Router loads, because the router keeps the address it finds and writes it back into the history.
Import `expo-router/entry` last there. A Clerk production instance puts nothing into the address. A Clerk development
instance adds `__clerk_db_jwt`, which Clerk's SDK has to read itself while it loads, so the router can write that
parameter back when Clerk answers within a few milliseconds. It belongs to the test users of that instance.

Android keeps the link that first started the app and reports it again when it creates the activity anew after the
process ended. The config plugin `mobile/plugins/with-fresh-start-link.cjs` changes `MainActivity` so that such a start
opens the start screen, and a link tapped at that moment still opens. The prebuild stops when it finds a `MainActivity`
that it cannot change. If you keep your own `mobile/android` directory or another plugin writes `onNewIntent`, add the
two methods from the plugin to your `MainActivity`, call `dropUsedStartLink(savedInstanceState)` right before
`super.onCreate`, and remove the plugin from `app.config.ts`.

Without that change in `MainActivity`, Android also reports a used link when it only creates the activity anew and keeps
the process. The app cannot tell such a report from a new tap, so after a session has ended it opens neither, or the next
account would see the page of the one before. This has one cost: someone signs out, closes the app with Back and taps the
same link again. If Android kept the process, the start screen opens. A second tap in the running app opens the link.
While the session lasts, the first tap opens it.

A mobile app with sign-in has `parseAppRoute` in `src/routes.ts`, because sign-in uses it. A web app with sign-in has `parseSignInReturn` there, which also drops each query parameter that `SIGN_IN_QUERY` does not name. Otherwise, add `parseAppRoute` with the first notification or stored path:

```ts
import { createRouteGuard } from '@baukit/navigation';

const LINKABLE_ROUTES = ['/'] as const satisfies readonly AppRoute[];

export const parseAppRoute: (value: unknown) => AppRoute | null = createRouteGuard(LINKABLE_ROUTES);
```

If the mobile app uses `expo-notifications`, hand `parseAppRoute` to `openNotificationTaps` from `@baukit/notifications-expo`.

## Screens that show one record

A screen can stay mounted while its address changes from record A to record B. Its state then stays too, so a form
saves what somebody typed for A into B.

### In an Expo Router app

Give each navigator that has pages with a record in the path the layout `pageOfOneRecord`:

```tsx
import { Stack } from 'expo-router';
import { pageOfOneRecord } from '@baukit/navigation/expo-router';

export default function ItemsLayout() {
  return <Stack screenLayout={pageOfOneRecord} />;
}
```

A page such as `items/[id].tsx` then needs nothing of its own. It starts anew when its path names another record, and it
keeps its state when only the query changes. A title that the page sets with `Stack.Screen` stays. The mobile template
sets the layout on its tabs, on the stack of the workspace section and on the root stack. Set it on every `Stack` that
you add. A layout does not see the parameters of the pages in a navigator below it.

In an app with sign-in the root stack has `pageOfOneAccount`, which includes `pageOfOneRecord`. A page there closes
when its session ends, and a page for another record belongs to the account that opened it.

Without the layout Expo Router keeps the page in these cases:

| Route | Same page, new id |
| --- | --- |
| Screen in the root stack | `setParams`, and `dismissTo` or `useGoUp` to another record of the same route |
| Screen in a stack inside a tab or inside another stack | Also a link from the system |
| Screen directly in the tabs | Every way to open it: push, navigate, replace and links |

Two kinds of pages must keep their state when the path changes:

- The steps of one flow, such as `setup/[step]`. A new page for each step would lose the answers.
- A page that waits for an outside service, such as `[id]/consent`. A new page would drop the open request. Such a
  page must tie the request to the id it was started for. Keep that id with the request, and when the answer comes,
  use it for that id only and not for the id in the address by then.

Leave such a page out by its route name, which is the path of its file below the folder of the navigator:

```tsx
<Stack
  screenLayout={(page) =>
    page.route.name === 'setup/[step]' ? page.children : pageOfOneRecord(page)
  }
/>
```

A `layout` on a single `Stack.Screen` has no effect here, because Expo Router does not pass it on.

In the root stack of an app with sign-in, return `flowOfOneAccount(page)` for the page that you leave out and
`pageOfOneAccount(page)` for all others. Both are in `src/page-of-one-account.tsx`. The page then keeps its state but
still closes when its session ends.

If a navigator has a `screenLayout` of its own, put it inside, so that its state starts anew too:

```tsx
function screenLayout(props: Parameters<typeof ownLayout>[0]) {
  return pageOfOneRecord({ route: props.route, children: ownLayout(props) });
}
```

The layout has three limits:

- It compares only the path. A page that picks its record from the query needs `key={id}` on the part with the state.
- It resets only what the page holds. A provider or a store above the page keeps its values.
- A request or a timer of the closed page can still finish. A late write to a cache, a draft store or the database must
  use the id it started with, or check that this record is still the open one.

### In a web app

The web template has no router. Its detail page is `/?item=<id>`, and `DetailRouteStateView` in
`web/src/route-state-view.tsx` takes that id as `record`. The content of `renderReady` starts anew for another record.

With TanStack Router, set `defaultRemountDeps: ({ params }) => params` in `createRouter`. Each page then
starts anew when a path parameter changes, and keeps its state when only a search value changes. Two cases need more.
A page that picks its record from a search value needs a `key`. A route that two pages share on purpose, such as a list
beside a detail, needs a `remountDeps` of its own.

React Router keeps the page too, and has no such setting. Give the part that holds the state the id as `key`:

```tsx
export function ItemPage() {
  const { id } = useParams();
  return <ItemEditor key={id} id={id} />;
}
```

### Test it

Use the real router: type into the form of A, open B by a link, and expect an empty form.

## Profile menu

Open the menu with a button that has `aria-haspopup="menu"` and an accurate `aria-expanded` value. Move focus to the first enabled item when keyboard input opens it. Arrow keys move between enabled items. Home and End move to the first and last enabled item. Enter and Space activate the focused item. Escape closes the menu and restores focus to its trigger. Tab closes the menu and continues through the document.

Focus and selection are separate. Focus marks the next action. Selection marks the current destination or account.

## Route focus

The web route focus controller from `@baukit/a11y-core/web` accepts a getter for the route heading. It retries while the heading mounts, stops if the user focuses another control, and restores the initiating control on exit. It is DOM-only. The generated mobile adapter calls it through Expo Router's focus lifecycle for Expo web and keeps native headings exposed with `accessibilityRole="header"`.

## Back or replace

A screen reached by a deep link has no history behind it. If its back control only calls the router's `back()`, the button does nothing. Resolve every back control on a directly reachable screen with `backOrReplace(navigation, fallbackDestination)`:

1. If the router reports history, go back.
2. Otherwise, replace the current entry with the fallback. Replace instead of push, so the next back press does not return to the screen the user left.

`deriveDetailRouteState` turns a detail query into exactly one of loading, invalid, not found, error or ready, so a cold deep link to a missing record shows a state instead of a blank screen.

The fallback is the screen's semantic parent. A detail screen falls back to its list, a nested form to the flow that owns it. Give each call site its own fallback.

`backOrReplace(navigation, fallback)` from `@baukit/navigation` does both. On the web, pass `browserNavigation()`. It goes back only when the entry behind the page belongs to the app, so a user who came from a search engine stays in the app. It asks the browser's Navigation API. A browser without it gets the fallback, because `history.length` also counts other sites and forward entries. `e2e/tests/qa-route-state.spec.ts` loads deep links cold and requires a recovery control on screen.

In an Expo Router app, call `useGoBack(fallback)` from `@baukit/navigation/expo-router`. It returns the action for the back control and works on Android, iOS and the web, also after a reload. `baukit/no-bare-router-back` reports a `router.back()` without a fallback.

A button whose label names its destination, such as "Back to items", calls `useGoUp(destination)` from the same module instead. It always arrives at that destination. When a screen below in the stack shows it, the button pops back to it, so that screen keeps its state, as Android and iOS do. Otherwise it replaces the current screen with the destination, also on a screen that is a tab itself because its folder has no `Stack` layout, and when the destination is in another tab. `router.dismissTo` does nothing in both cases and logs no message, so do not call it directly. A destination inside another section opens above the screen where the user left that section. `useGoUp` never follows browser history, which can lead elsewhere: a section that reopens on its last detail screen has the screen the user came from behind it, not the list. Keep `useGoBack` for a control labelled only "Back".

A route guard can hide the target. `Stack.Protected` removes `/` from the route tree while nobody is signed in, and Expo Router ignores an action for a screen that is not there, without a message. The button then looks dead. The same is true for a `router.replace('/')` of your own. So a page that opens signed in and signed out picks a target that is open in both states:

```tsx
const goBack = useGoBack(signedIn ? '/' : '/sign-in');
```

Four kinds of pages need this:

- the page for an unknown address, `app/+not-found.tsx`
- legal pages, such as the privacy policy and the imprint
- the page to which another service returns after the person connected it
- the page that stays open after an account was deleted

In a development build and in tests, `useGoBack` and `useGoUp` throw an error that names the hidden target when the press leaves the page open. They check it after the render that follows the press, so a press that also signs in or out can use the target it opens. A production build does nothing, as before. The hooks do not choose another target, because only the app knows which one fits. They cannot see a guard inside a layout that has not opened yet, so give a test to each page of this kind that starts signed out.

## Back in an Expo Router app

Back shows the screens in the order the user saw them, with one limit. As in plain Expo Router, a `router.replace` out of a section also drops the screens that the section's `Stack` still holds from that order. These settings from the mobile template do that:

- `Tabs` sets `backBehavior="fullHistory"`. Without it, Back on any tab opens the first tab. `baukit/tabs-back-behavior` requires the prop. Set it to another value when a section has a fixed parent.
- `Tabs` sets `UNSTABLE_router={fullTabHistory}` from `@baukit/navigation/expo-router`. Expo Router removes the wrong entry from the tab history on `router.replace` between tabs. With `fullTabHistory` the new screen takes the place of the open one. Back between tabs skips an entry with the same screen and parameters as the open one. When only such entries are left, `router.canGoBack()` returns false. A section opened with other parameters, such as `/library?filter=open`, gets an entry of its own, and Back restores the parameters of the entry before. A nested `Stack` handles Back before the tabs do, so a screen pushed twice there shows twice. Use `fullTabHistory` only with `fullHistory`.
- A link can arrive before the tabs are there, for example while a loading page stands in their place. `fullTabHistory` then opens its page above the screen on which the app started, or above the first tab when the app was signed out at the start or when `router.replace` had opened another page. If the start and the link are in the same section, Back follows the pages of that section: with an `initialRouteName` it goes to its start page, without one it closes the app.
- The root layout calls `useWebHistorySnapshot()`. Expo Router saves the first page of a visit before its screens exist, so browser Back built that page again without the text the user had typed. The hook saves it again once the screens are there. It also keeps the root layout mounted when Back or Forward crosses a reload. Expo Router forgets its entries on a reload and starts the whole app a second time on such a step. The earlier page itself opens anew from its address.
- The tab bar calls `pressSection(tabs, name)` for another section. That section opens on the screen the user left. `tabs` is the argument of `tabBar`, and `name` is the route below the tab layout. The template uses the route name as the `id` of each navigation item.
- The layout of a nested `Stack` exports `unstable_settings = { initialRouteName }`. Back from a deep link into the section then shows its first screen.
- A link that the app opens itself, such as after a sign-in, goes through `useOpenLink()` from `@baukit/navigation/expo-router`. Expo Router applies `initialRouteName` only to the link that starts the app, so after `router.replace(link)` Back on Android closes the app. The option `withAnchor` of Expo Router adds `initial=false` to the address, and tabs that mount after the link add their first tab to the history. With a loading page inside the layout of the tabs, `withAnchor` can also lose the pages of the section: the page is on the screen, and Back goes to the first tab.
- `useOpenLink()` also uses the tabs that are already there when pages lie above them, such as `settings` above `(tabs)` in the root stack. Those pages close, the linked section opens, Back shows what it shows after a start with the link, and the other tabs keep their state. A link to a page that itself lies above the tabs replaces only the open page.
- Open the page of a tapped notification with `useOpenLink()` too. `router.push` and `router.replace` from a page above the tabs add a second tab navigator, which starts empty. `router.dismissTo` uses the tabs that are there, but the start page of the section is missing below the linked page. From a tab, `dismissTo` does nothing for a page in another section.
- `+native-intent.ts` returns `/` for the sign-in callback. While nobody is signed in, `Stack.Protected` hides the tabs and the router ignores that address. In a root layout that always declares the tabs, the callback opens the first tab before the linked page. Such an app returns `null` for a callback with `initial: false`, and the router stays where it is.
- Do not unmount open tabs or stacks. An app that shows a loading page or a question in place of the tabs and then shows the tabs again starts at the first tab. The open page and the Back path are gone, whichever way the person got there. Show the question above the tabs, for example in `AccessibleDialog`, or ask before the tabs mount for the first time.
- The route guard in the root layout drops the signed-in screens when the account changes, also when the earlier account never signed out. `Stack.Protected` with a guard that only asks for a session keeps them open for the next account, with their parameters. `useAccountGuard` in the mobile template closes the guard for exactly one render when another account follows directly. A page that calls `router.replace` for the new account waits until it is true again, because a call during that render is lost or keeps the old page for one more render.
- A route with a parameter belongs into a `Stack`, not into `Tabs` with `href: null`. A tab exists once, so the second item replaces the first one, and Back skips it. `baukit/no-hidden-parameter-tab` reports it.
- An app that holds browser Back, for example while a form has unsaved text, adds its `popstate` listener before the router mounts and calls `stopImmediatePropagation()`. Chromium runs the listeners of `window` in the order in which they were added, also with `capture`, so a later listener runs after the page has changed.

`useWebHistorySnapshot`, `useGoUp` and `fullTabHistory` read modules inside Expo Router. Tests in the package run them against a real route tree, on the web in Chromium and WebKit, and compare random walks through the tabs on native with the screens the user saw. The peer range accepts only the Expo Router minor version that the test covers.

## Scroll position

An app that writes `history.pushState` itself calls `startScrollHistory()` from `@baukit/navigation` once at startup, as `src/bootstrap.tsx` of the web template does. A new page opens at the top. Back and Forward return to the old position, also after a reload. Use `history.replaceState` for filters, so the list keeps its position.

After a reload or Back, the old position wins over a scroll that the app makes while it shows the page. A screen that always opens at the top or at its heading, such as a first-run wizard, calls `stopScrollRestore()` from `@baukit/navigation` right before its own scroll, for example `window.scrollTo(0, 0)`. The scrolls of the app then stay, and Back returns to the position they left. The call works only after `startScrollHistory()`.

It scrolls the window, not an inner element. A router with its own scroll restoration, such as TanStack Router's `scrollRestoration`, does not need it.

## Check the way back

Each app has one table, `navigation-back.json`. The web app keeps it in `web/e2e/`, the mobile app in `mobile/.maestro/`. A row is one visit:

```json
{
  "name": "from a detail that a link opened",
  "start": "/items",
  "steps": [
    { "press": "First item", "screen": "/items/1" },
    { "open": "/items/2", "screen": "/items/2" }
  ],
  "back": ["/items/1", "/items"],
  "button": { "press": "Back to items", "screen": "/items" }
}
```

`press` is the accessible name of a link or button, or a list of names to press in order when a menu opens first. When the app may run in several languages, put the labels of one control in a list inside that list: `[["Inbox", "Eingang"]]`, or `["Menu", ["Inbox", "Eingang"]]` after a menu. The web table takes one label per control. Each label is literal text, so `|` and other signs of a pattern have no meaning. Maestro taps the first element whose text or name matches, so use a name that only one element on the screen has. With `SectionPicker` on the screen, its label repeats the name of the tab, so press `["Workspace, Items", "Privacy"]` and not `"Workspace"`. A section with children only unfolds in the rail, so reach its screens with `open` when the row runs on wide screens too. `open` loads an address as a link from another app does. `back` lists every screen that Back shows, up to the first one. `button` names the app's own Back control on the last screen and the screen it opens. A control labelled with a destination, such as "Back to items", opens that destination in every row.

To add a row:

1. Add the object to the table. Cover tab to tab, list to detail, a link into another section, a screen two levels deep and a cold deep link.
2. Web: run `pnpm run test:e2e`. `e2e/tests/qa-back.spec.ts` walks each row in Chromium and WebKit with Back and then Forward, and compares address, headings and scroll position. `"reload": true` reloads the last screen first. `"field": "Note"` types into the field with that label on the first screen and expects the text after Back.
3. Mobile: run `pnpm run back-flow`, which writes `.maestro/navigation-back.yaml`, and commit both files. `pnpm run typecheck` fails when they differ. On Android the flow presses the system's Back button for each entry, then once more, and expects the app to close. iOS has no such button and skips the rows.
4. Mobile: `src/navigation-back.test.tsx` walks the same rows through the real tab layouts in Jest. Add a new route to its `modules`.

## Reduced motion

Read `{ reducedMotion, resolved }` from `useReducedMotionPreference()`. Do not start rail or sheet transitions before the preference resolves. When reduced motion is active, do not slide, scale, or spring between the compact bar and wide rail. Open sheets without spatial motion. Focus moves at the same logical point in both modes.

## Browser evidence

Test widths 320, 1023, and 1024 with short and normal heights. The generated Playwright helpers check horizontal overflow, fixed-navigation overlap, scroll-container containment, and 44-by-44 CSS-pixel targets. The console check rejects every warning outside an exact allowlist. Each allowlist entry must state why it is safe.

`qa-navigation` follows every visible internal link of each route and fails when the document loads again. It also opens each overlay, changes the route and fails when the overlay stays.

## Shared component integration

Import models from `@baukit/navigation`, DOM components from
`@baukit/navigation/web`, and React Native components from
`@baukit/navigation/native`. Import `@baukit/navigation/web.css` in DOM apps.
The web entry never loads React Native. Pass `pathname` and `onNavigate` to
connect any router. Use `renderLink` only when a router needs its Link component,
and forward the supplied anchor and focus props.

Supply unique ids, labels, hrefs and icon renderers for main items. Children
have their own ids, labels and hrefs. Include the section root in its children
when it belongs in the rotation. `matches` can recognize aliases or nested
routes. Without it, a route matches its href and slash-delimited descendants.
The longest matching child wins. A missing match selects nothing and starts
rotation at the first child.

The rail expands to 280 pixels and collapses to 76 pixels. Main icons sit left
of labels. Collapsed rows retain accessible names and web titles. A section
with children is a disclosure button with `aria-expanded` and `aria-controls`.
Its children follow it directly, indented beside a guide line. The active group
starts open. Clicking a collapsed disclosure expands the rail and opens that
group. Active leaves use a muted accent background, accent text and a bold
label. The parent of an active child has accent text and icon without a fill.

Compact bars keep icons above short labels. With a large text size of the system, the labels grow only as far as all
entries fit into the bar, so short labels stay larger there. An inactive tab opens its root; an
active tab rotates to the next child and wraps. `SectionPicker` presents every
child for direct selection through a full-width section and current-page
trigger. Keep profile last in both layouts. A profile accepts initials, an
optional image, and either an href or a product-provided menu. Handle async menu
action failures in the product.

Control and persist collapse with `collapsed` and `onCollapsedChange`, or use
`defaultCollapsed` for local state. DOM navigation is fixed, so reserve rail
width and bar height in content. Native navigation occupies its container;
Expo Tabs must position the custom tabBar left for expanded layouts and bottom
otherwise. Pass safe-area insets. Native `NavigationTheme` maps background,
text, muted, activeBackground, activeText, ancestorText, border and focus to the corresponding
semantic color tokens, plus spacing and radius to compiled numeric tokens.
Blend the accent over the navigation background at 14% for activeBackground.
Use the accent for activeText and ancestorText. Check activeText against
activeBackground and ancestorText against background in both themes with
ui-tokens contrast helpers.

An app that sets `typography.fontFamily` gets no bold open entry by itself. Name the
file of the heavier face in `activeFontFamily`, or set `activeFontWeight` for a family
that has that weight. This holds for every text of the app: next to a family that
`expo-font` loaded from a single static file, Android draws a `fontWeight` of 600 or
more and `fontStyle: 'italic'` in Roboto.

Don't set a fixed `lineHeight` on a text in such a font. Android 14 and newer enlarge the letters
more than the line, and some fonts then lose the lower part of g, j and p. Spread
`lineHeightStyle(21)` from `@baukit/navigation/native` into the style instead. With an
enlarged font size on Android the text then gets the line height of its font. Everywhere else
the value stays.

The package's browser suite checks Chromium and WebKit at 320, 1023 and 1024
pixels and heights 568 and 720. Keep product checks for actual primary actions,
scroll containers, console messages and screen-reader behavior.

On native, the compact bar is 75 dp high at the normal text size, plus the bottom
inset. It grows with the system text size, to 111 dp at twice the size. The
theme's `navigation` metrics and a slot above the entries change the height too.
Use `useNavigationBarHeight(bottomInset, theme, slotHeight)` from
`@baukit/navigation/native` for content padding outside a navigator that measures
its tab bar. It returns the height the bar draws, also when long labels are
drawn smaller to fit.

## Reference

- [Frontend](frontend.md)
- [ADR 0005: shared application navigation](../adr/0005-shared-application-navigation.md)
- [Accessibility contract](../platform/accessibility-contract.md)
