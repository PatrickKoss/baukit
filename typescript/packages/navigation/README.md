# @baukit/navigation

Collapsible navigation for React DOM and React Native. Products supply routes,
copy, icon renderers and tokens. The package imports no icon library or Tailwind
code, and only the `expo-router` entry imports a router.

## Entries

- `@baukit/navigation` contains the TypeScript model, validation, active-route
  resolution, section rotation, disclosure reducer and layout selection. It has
  no React runtime import.
- `@baukit/navigation/web` contains `AppNavigation` and `SectionPicker` for DOM.
  It never imports React Native, including through `a11y-core`.
- `@baukit/navigation/native` contains those components for React Native and
  React Native Web. Use `AppNavigation` as an Expo Router custom `tabBar`.
- `@baukit/navigation/expo-router` contains `useGoBack`, `useGoUp`, `pressSection`,
  `fullTabHistory`, `pageOfOneRecord`, `useOpenLink` and `useWebHistorySnapshot` for Expo Router
  apps. It needs the optional peer `expo-router`.
- `@baukit/navigation/web.css` styles the DOM entry with `--bk-*` variables.

```tsx
import { AppNavigation, SectionPicker } from '@baukit/navigation/web';
import '@baukit/navigation/web.css';

const progress = {
  id: 'progress',
  label: 'Progress',
  href: '/progress',
  icon: ({ active, size }) => <ChartIcon filled={active} size={size} />,
  children: [
    { id: 'overview', label: 'Overview', href: '/progress' },
    { id: 'history', label: 'History', href: '/progress/history' },
  ],
};

<AppNavigation
  label={copy.primary}
  collapseLabel={copy.collapse}
  expandLabel={copy.expand}
  closeLabel={copy.close}
  items={[progress]}
  pathname={pathname}
  onNavigate={(href) => router.navigate(href)}
  profile={{ label: 'Account', initials: 'AB', href: '/profile' }}
/>;
<SectionPicker closeLabel={copy.close} item={progress} pathname={pathname} onNavigate={navigate} />;
```

Declare `items` as `readonly NavigationItem<AppRoute, NavigationIcon>[]`. `AppRoute`
is the app's route type, so a link to a missing screen fails to compile. Web and native entries each export `NavigationIcon`. Renderers
receive `{ active, size }`. The wrapper hides decorative icons from assistive
technology. Include section roots in `children` when they belong in the cycle.

The default route match compares paths and ignores query strings and hashes. It accepts an exact path or a slash-delimited descendant.
`matches(pathname)` replaces it. Children win over parents, and the longest
matching href wins among children. Pass a custom matcher for route aliases,
search parameters or hashes. A missing match selects nothing. `nextSectionHref`
returns the first child for a missing match and wraps at the last child.

## Back and scroll position

`backOrReplace(navigation, fallback)` goes back when the app has history and opens
`fallback` otherwise. Pass `browserNavigation()` on the web. It goes back only to a
page of the same origin:

```ts
import { backOrReplace, browserNavigation, startScrollHistory } from '@baukit/navigation';

backOrReplace(browserNavigation(), '/items');
startScrollHistory();
```

`startScrollHistory()` is for an app that calls `history.pushState` itself. It opens a
new page at the top and restores the window's position on Back, Forward and reload. While the
page is too short for that position it waits, also when a shorter screen replaces a restored
page. It stops when the user acts, the app scrolls or another page opens. A screen that always
opens at the top or at its heading, such as a first-run wizard, calls `stopScrollRestore()` right
before its own scroll. Otherwise the restored position wins after a reload.

`backOrReplace` and `startScrollHistory` use the Navigation API. Without it, Back opens the
fallback and the browser handles the scroll position.

An Expo Router app uses the hook and sets up its tabs like this:

```tsx
import {
  fullTabHistory,
  pageOfOneRecord,
  pressSection,
  useGoBack,
  useGoUp,
  useWebHistorySnapshot,
} from '@baukit/navigation/expo-router';

const goBack = useGoBack('/library'); // the "Back" button of a detail screen
const backToLibrary = useGoUp('/library'); // a "Back to library" button

<Tabs
  backBehavior="fullHistory"
  UNSTABLE_router={fullTabHistory}
  screenLayout={pageOfOneRecord}
  tabBar={(tabs) => <TabBar onPress={(name) => pressSection(tabs, name)} />}
/>;
```

`useGoUp` also works on a screen of `Tabs` whose folder has no `Stack` layout, and for a destination
in another tab. `router.dismissTo` does nothing in both cases.

`useOpenLink` opens a link that the app follows itself, such as after a sign-in or from a tapped
notification. Back then shows what it shows after a start with the link. When pages lie above the tabs
that the link leads into, they close and the other tabs keep their state. `router.push` and
`router.replace` add a second tab navigator there. `router.dismissTo` uses the tabs that are there, but
leaves out the start page of the section.

Expo Router can keep a page such as `items/[id]` open and only swap its parameters, for example when a
link opens another item. `pageOfOneRecord` as `screenLayout` of a `Stack` or of `Tabs` starts the page
anew then, so a form never saves the draft of one item into the next. The page keeps its state when only
the query changes. Set it on each navigator that has such pages. A single screen that keeps its state,
such as `setup/[step]`, is left out by its route name, as in the [navigation guide](../../../docs/guide/navigation.md).

Call `useWebHistorySnapshot()` once in the root layout. The navigation guide explains each
setting.

## Untrusted routes

A notification's data, a `returnTo` parameter and a stored return path can hold anything.
`createRouteGuard` takes the routes they may open and returns a function that gives back
one of them or `null`:

```ts
import { createRouteGuard } from '@baukit/navigation';

const parseAppRoute = createRouteGuard(['/', '/profile', '/items/[id]']);

parseAppRoute('/items/42?tab=notes'); // '/items/42?tab=notes'
parseAppRoute('//evil.example'); // null
```

A dynamic screen such as `app/items/[id].tsx` in an Expo app with typed routes is in `AppRoute`
as `/items/${string}`. Link to it with a template string, and list its pattern in the guard:

```ts
const LINKABLE_ROUTES = ['/', '/items/[id]'] as const satisfies readonly AppRoute[];
const parseAppRoute = createRouteGuard(LINKABLE_ROUTES);

router.navigate(`/items/${item.id}`);
```

`[id]` accepts one path segment and a final `[...rest]` one or more. The guard rejects absolute
URLs, `//host`, backslashes, whitespace, `javascript:`, dot segments and their encoded forms. It
does not check the query or the hash, so parse those in the screen.

With `keepQuery` the guard returns the route without its fragment and with only the query parameters that the route
names. A parameter that occurs twice keeps both values, and the encoding of a value does not change. Use it for a route
that you store, because a query can hold a one-time code. `createSignInReturn` keeps such a route while the browser is
at the sign-in page of the provider:

```ts
import { createRouteGuard, createSignInReturn } from '@baukit/navigation';

const parse = createRouteGuard(['/', '/items/[id]', '/invite/[token]'], {
  keepQuery: { '/items/[id]': ['tab'] },
  storage: { '/items/[id]': 'stored', '/invite/[token]': 'memory' },
});
const signInReturn = createSignInReturn({
  key: 'product.return-route',
  storage: () => window.sessionStorage,
  parse,
});

signInReturn.remember('/items/42?tab=notes&code=one-time#top');
signInReturn.take(); // '/items/42?tab=notes'
signInReturn.take(); // null
signInReturn.remember('/invite/one-time-code'); // stores nothing
```

`storage` needs an entry for each pattern with a placeholder, and a missing one is a type error. The guard returns `null`
for a `memory` route, also when the path has another case or encoding or matches a `stored` pattern too. A listed route
without a placeholder goes first, so `/invite/new` can be stored beside `/invite/[token]`. `RouteStorage` is the type of
the record. A guard without options stays the one to open a route with.

`remember` forgets the kept route when `parse` rejects the new one, and `take` checks the stored value again. Name only
parameters that are no secret.

### A page with a one-time code

A `memory` route can name `opensAt`, a listed route without a placeholder. `createHeldRouteGuard` then splits the link
into the address to open and the secrets. `secretQuery` does the same for secrets in a query. Declare both query lists
`as const`: a name in both is a type error.

```ts
import {
  createHeldRouteGuard,
  dropHeldParams,
  holdParams,
  useHeldParams,
} from '@baukit/navigation';

const parseHeldPage = createHeldRouteGuard(['/', '/invite', '/invite/[token]'], {
  storage: { '/invite/[token]': { memory: true, opensAt: '/invite' } },
  keepQuery: { '/': ['page'] },
  secretQuery: { '/': ['code'] },
});

const page = parseHeldPage('/invite/one-time');
// { pattern: '/invite/[token]', route: '/invite/one-time', opensAt: '/invite', params: { token: 'one-time' } }
```

Give `route` to `BrowserSessionClient.login({ returnRoute })` of `@baukit/auth-web`. After the sign-in, pass the route
that comes back through the guard again, call `holdParams(page)` and open `page.opensAt`. The screen there reads the
secrets with `useHeldParams('/invite/[token]')`. It gets them once, keeps them while it is mounted, and gets `null`
after a reload. `dropHeldParams()` forgets them, so call it when the account changes or ends. Redeem a code only after a
press, never when the screen loads.

## Layout

Below 1024 pixels the component renders a bottom bar with icons above labels.
It supports six main items plus an optional profile. At 320 CSS pixels, the web
bar has 310 pixels after 5 pixels of padding on each side. Seven 44-pixel targets
need 308 pixels. Longer labels ellipsize inside their buttons; accessible labels
retain the full text. At 1024 pixels it renders a 280-pixel rail. Collapse reduces
it to 76 pixels. The active section starts open. Clicking a collapsed disclosure
expands the rail and opens that section.

`collapsed`, `defaultCollapsed`, and `onCollapsedChange` support controlled and
uncontrolled state. Persist the controlled value in the product's preference
store. Supply `collapseLabel`, `expandLabel`, and `label` from the product's catalog. Web and native `AppNavigation` and `SectionPicker` also require `closeLabel` for the visible and accessible menu Close control. Components have no English defaults.

Web uses real anchors. `onNavigate` intercepts only an unmodified primary click.
Without it the browser follows the href. `renderLink(props)` can return a router
Link. Forward every supplied prop, especially href, ref, onKeyDown, onClick and
ARIA attributes. Keep modified clicks in the browser. TanStack Router products
can map `href` to `to`, or use `onNavigate` with their router instance.

Set `replace` on `SectionPicker` to replace the current history entry when a
section is picked. It defaults to `false`. Existing callbacks keep their
arguments unless replacement is requested. Web receives
`onNavigate(href, event, { replace: true })`; native receives
`onNavigate(href, { replace: true })`. The product's adapter must apply the option:

```tsx
// Web with React Router
<SectionPicker
  closeLabel={copy.close}
  item={progress}
  pathname={pathname}
  replace
  onNavigate={(href, _event, options) => navigate(href, { replace: options?.replace ?? false })}
/>;

// Native with Expo Router, alongside the required item, labels, pathname and theme
const onNavigate = (href: string, options?: { readonly replace: boolean }) => {
  if (options?.replace === true) router.replace(href);
  else router.navigate(href);
};
```

Web `renderLink` receives `replace: true` for picker links when replacement is
requested. Otherwise the field is omitted, so existing renderers keep their
props. A router Link can apply it. Remove it before spreading props onto a DOM anchor.
The default anchor renderer removes it. Modified clicks keep normal browser
behavior.

A profile accepts either `href` or a nonempty `menu`. Menu entries have unique
ids, labels and either `href` or synchronous `onSelect`. Set `tone: 'danger'`
for destructive actions. Web uses `color.status.danger`; native uses the
`NavigationTheme.danger` token against `background`. Check that pair at 4.5:1
in both themes. Native invokes callbacks after the menu closes, using iOS
`onDismiss` or the first frame after unanimated Modal removal on Android/web.
Link entries accept `matches(pathname)`. Only the most-specific matching path is selected in a menu. A product owns async
action errors. Start an async sign-out in `onSelect` and handle its rejection in
the product. `imageUrl` renders an avatar, with initials after an image failure.
`renderAvatar({ active, size })` replaces the image or initials with a product
glyph or frame on web and native. It receives the route selection state and the
28-unit avatar size. Return decorative content. The wrapper hides it from
assistive technology; the profile label and subtitle still name the button.
While the avatar shows the initials, the name starts with them, as in
`AB, Account`, so voice control finds the button by the text on the screen.
Web custom avatars have no default background or circular frame.
The profile stays last in the bar and at the bottom of the rail.

Active leaves use a muted accent background with an accent icon and bold label.
In the expanded rail, the parent of an active child has accent text and icon
without a fill. The active icon renderer receives `active: true` for both rows.
In the bar and collapsed rail, the parent gets the fill. Web rows expose
`data-active="page"` or `data-active="ancestor"`; inactive rows omit the attribute.
A link to the open page has `aria-current="page"`. The button of the section or the profile menu
with the open page has `aria-current="true"`.
Override `--bk-navigation-active-background`, `--bk-navigation-active-text` and
`--bk-navigation-ancestor-text` on `.bk-navigation` to match a product palette.
The default background mixes 14% accent over the navigation background.

## Native tokens and shell

Supply a `NavigationTheme` from the product's compiled ui-tokens. Do not use
raw brand colors in the navigation component.

| NavigationTheme field | Semantic token                                       |
| --------------------- | ---------------------------------------------------- |
| background            | color.background.primary or surface                  |
| text                  | color.text.primary                                   |
| danger                | color.status.danger                                  |
| muted                 | color.text.muted                                     |
| activeBackground      | blendColors(accent, background, 0.14) from ui-tokens |
| activeText            | color.background.accent                              |
| ancestorText          | color.background.accent                              |
| border                | color.border.primary                                 |
| focus                 | color.focus.ring                                     |
| spacing               | space.small                                          |
| radius                | radius.small                                         |

Use a tested contrast pair for `activeText` and the muted `activeBackground`.
Check `ancestorText` against `background` too. `blendColors` and `contrastRatio`
from ui-tokens check these pairs in both themes. Native
changes are immediate. Web width transitions run only after reduced motion
resolves and only if motion is allowed.

Set Expo Tabs' `tabBarPosition` to `left` in rail mode and `bottom` otherwise.
Pass the safe-area insets and pathname to the custom tab bar. The component
occupies layout space on native. The DOM component is fixed; reserve its width
or bottom height in the content shell. `NAVIGATION_DIMENSIONS` exports those
numbers, including 44-unit web and iOS targets and 48 dp Android targets. Match the shell's margin and width transitions to the rail, or reserve
the expanded width. Enable transitions only for `data-motion="standard"`.
Include the bottom safe-area inset. The section picker belongs inside
the current section's content. The DOM picker measures the space below its
trigger and above the compact bottom bar. Long sections scroll inside that
space. It updates the limit when the viewport, content layout, or scroll
position changes.

On native, the profile menu and section picker open in a transparent modal that
draws under edge-to-edge system bars. `AppNavigation` pads that modal by its
`insets` plus 8 units. Pass the same `insets` to the native `SectionPicker`.
Without insets, both keep the 8-unit padding.

For compact native content, `useNavigationBarHeight(bottomInset, theme)` reserves
space using the current font scale and the bar's typography and spacing. Pass the
same theme as `AppNavigation` when you customize it. The default height is 75 dp
before the bottom inset. `getNavigationBarHeight(fontScale, bottomInset, metrics)`
provides the same calculation without a hook. Its optional metrics are `spacing`,
`fontSize` and `lineHeight`. `NAVIGATION_DIMENSIONS.nativeBar` is the default native
height; `bar` remains the 64-pixel DOM height.

The compact bar fits its entries in this order: every entry is inside the bar, every
label is complete, and the labels are as large as the text size of the system asks for.
At a large text size the labels therefore grow only as far as all of them fit. They are
never smaller than at the normal text size, and the longest ones end in an ellipsis if
even that does not fit. A label has one line. All entries have the same width while
their labels fit, and a long label gets more room otherwise. The bar measures each label
in the style of the open section, so nothing moves when another section opens. Its height
follows the text size of the system alone, so `useNavigationBarHeight` knows it without
the labels. On the web the same holds when only the text is enlarged. Page zoom narrows
the page instead, and the labels keep their size there.

Keep route-heading focus in the product. Use
`createRouteFocusController` from `@baukit/a11y-core/web` for DOM route changes,
and the product's screen-transition adapter on native. Navigation does not know
which heading has mounted.

The DOM stylesheet uses stable `bk-navigation*` classes and `data-layout`,
`data-collapsed`, `data-active`, `data-open`, and `data-motion` attributes.
Products can override these selectors in plain CSS or Tailwind.

## Verification

`pnpm test` runs model and DOM tests, native tests with React Native Testing
Library and the React Native Jest preset, and checks the packed exports. `pnpm test:browser` runs Playwright through
Vitest in Chromium and WebKit at 320, 1023 and 1024 pixels, with short and normal
heights. It checks geometry, 44-pixel targets, browser warnings and axe. It also
opens a real Expo Router app and a React Router app in frames and walks their history.

A profile can supply `subtitle` for a name or sync status. The expanded rail and
profile menu display it below the label. The profile button includes both lines
in its accessible label, including in collapsed and compact navigation.

Native `NavigationTheme.typography` can set `fontFamily`, `activeFontFamily`, `fontSize`,
`barFontSize`, `subtitleFontSize`, `fontWeight`, `activeFontWeight`, `lineHeight`
and `letterSpacing`. Selected entries use `activeFontFamily` when set and `fontFamily`
otherwise. Set it when the font ships one file per weight, such as
`IBMPlexSans_600SemiBold` from Expo Google Fonts, so Android renders a real
semibold. Sizes and line height use React Native units. On Android
with an enlarged font size, the labels of the rail and of the menus use the line height of
their font and ignore `lineHeight`, because a small value would cut the lower part of g, j and p. Omitted fields
keep the default sizes and weights. The selected entry has weight 700 in the system
font. In a font family of the app it has `fontWeight`, or 400 without one, unless you
set `activeFontWeight`. A family that `expo-font` loads from a single static file
has no bold or italic face, and Android then draws text with a `fontWeight` of 600 or
more, or with `fontStyle: 'italic'`, in Roboto. So name the file of the heavier face
in `activeFontFamily`, and set `activeFontWeight` only for a family that has that
weight. The font family also applies to menu entries,
initials and section pickers, as the web navigation inherits its CSS font family.

## Brand and accessory slots

Pass `renderBrand(state)` for a wordmark or logo and `renderAccessory(state)`
for status or a product control. Both receive `{ layout: 'bar' | 'rail', collapsed }`.
Return a small logo and compact status in a collapsed rail. Supply accessible
names for logos and controls. Slot content keeps its own semantics.

The rail puts both slots above its controls. The compact bar puts them above
the stacked icon and label targets. Web wraps the slot row when its content does
not fit. Native measures the slot row and includes it in `getNavigationBarHeight`
through `NavigationBarMetrics.slotHeight`.
`useNavigationBarHeight(bottomInset, theme, slotHeight)` accepts the same height.

On both platforms, `onBarHeightChange(height)` reports the full compact bar
height, including slots and safe areas. Store it in the content shell to reserve
bottom space. Web reports rendered height with a ResizeObserver, including font
changes. Native reports the height from the same calculation it uses to size
the bar. Use this callback when slots can change size.
