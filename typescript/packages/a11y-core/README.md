# `@baukit/a11y-core`

`@baukit/a11y-core` holds the accessibility behavior that web and React Native products share:
overlay focus, inert background content, announcements, reduced motion, and keyboard movement
through groups and forms. For native apps it also keeps text fields and buttons above the open
screen keyboard and has a row for a setting that is on or off. Products keep their components, copy, and visual design local.

The package imports React and React Native and nothing else. Both are peer dependencies, so the
product's Expo SDK decides the versions, and React Native is optional.

## Three entry points

A React Native product imports the package root for everything except the dialog, the keyboard view and
the switch row, which are in `@baukit/a11y-core/native`. That entry exports `Dialog`, `KeyboardAwareView`,
`KeyboardAwareScrollView`, `KeyboardGroup`, `keyboardAwareScrollProps`, `useKeyboardOpen` and `SwitchRow`, and neither of the other entries imports it. A plain React web app imports
`@baukit/a11y-core/web` and gets `announce`, `useFocusTrap`, `useInert`, `useAriaHiddenInert`,
`useReducedMotion`, `useReducedMotionPreference`, `useRovingMenu`, `nextEnabledMenuIndex`,
`useSingleFlight`, `createRouteFocusController`, and the `dom-boundary` helpers. Nothing reachable
from that entry imports `react-native`, at runtime or in its types, so the app needs no React
Native in its dependency tree. `react-native` is an optional peer dependency for exactly that
reason.

The DOM hooks ask whether a document exists rather than asking `Platform` which OS this is. The
two questions have the same answer here: every branch those hooks guard reads or writes the DOM,
React Native Web gives them a real document, and React Native has none. Hooks with a genuine
platform split, such as `useOverlayA11y`, keep reading `Platform` and stay behind the root entry.
`announce` and `useReducedMotion` exist on both entries: the root version reads `Platform`, and the
`/web` version is its DOM half.

## Overlays

`useOverlayA11y` is one contract over two platforms that behave nothing alike.

```ts
const { backgroundProps, containerProps } = useOverlayA11y({
  active: visible,
  containerRef: panelRef,
  inertContainerRef: overlayRootRef,
  initialFocusRef,
  onEscape: onClose,
  triggerRef,
});
```

On web it moves focus into the overlay, contains Tab and Shift+Tab, calls `onEscape`, and makes
everything outside `inertContainerRef` inert. On close it checks focus on the next task so
`useInert` can release the background first. It keeps focus on a connected element outside the
closing container unless that element is in an `inert`, `hidden`, or `aria-hidden="true"` subtree.
Otherwise it restores the opener if the opener is still connected. Reopening before the task
runs cancels the pending restore.

While the overlay is open, focus that falls to the document body comes back to the container. This
happens when a button disables itself during a request, when a new `key` replaces the focused
element, or after a click on an empty area. An element that was disabled or `inert` gets focus back
once it is available again, unless focus has moved on. With nested overlays only the one opened last
does this, and focus on an element outside stays there. A container without a `tabindex` gets
`tabindex="-1"` the first time it needs focus.

Both `useFocusTrap` and `useOverlayA11y` accept two optional callbacks:

- `restoreFocus?: () => boolean` decides whether to restore the opener. It defaults to true.
- `returnFocus?: () => FocusTarget | null` supplies a fallback when the opener is disconnected
  or `restoreFocus` returns false. A `FocusTarget` has a `focus()` method, so an element or native
  view can be returned directly. Web only focuses a connected fallback.

The callbacks run when restoration is needed, after the outside-focus check on web. Changes to
either callback do not restart the trap. To leave focus alone, pass `restoreFocus: () => false`
without a fallback. To return to a route heading when an action removes the opener:

```ts
useFocusTrap({
  active: visible,
  containerRef: panelRef,
  restoreFocus: () => !navigatingRef.current,
  returnFocus: () => headingRef.current,
});
```

On native it waits before requesting accessibility focus, so no focus lands before layout. On
close it returns focus to `triggerRef`. Native cannot discover what previously held accessibility
focus, so the caller owns that ref. The hook resolves the ref again on close and uses
`returnFocus` if the trigger has unmounted or `restoreFocus` returns false. Native cannot inspect
current accessibility focus, so it cannot apply the web outside-focus check. Pass `triggerHandle`
instead when the node tag is already resolved; the caller must keep that tag valid until close.

The wait defaults to `InteractionManager.runAfterInteractions`, which React Native 0.86 deprecates
without offering a replacement for "after the overlay presented". Products with a real
presentation event should pass `deferFocus` and drive the focus request from it:

```ts
const deferFocus = (task: () => void) => {
  layoutTasks.push(task);
  return { cancel: () => remove(task) };
};
```

Spread `backgroundProps` onto the content _behind_ the overlay, never the overlay itself. It sets
`accessibilityElementsHidden` and `importantForAccessibility` while the overlay is open, and is
empty on web and while closed. Spread `containerProps` onto the overlay container.

`useFocusTrap` and `useInert` are the web halves on their own, for products that compose their own
overlay. Call `useInert` first: focus can only enter a container that is not inert. The opener gets focus back in either order. The overlay that
opened last decides what is inert, also when its container was already in the page while another
overlay opened. `useAriaHiddenInert` covers a separate problem: routers mark inactive web scenes
`aria-hidden`, which leaves their descendants in the keyboard focus order. Mount it once at the
app root. Put `ARIA_HIDDEN_INERT_OPT_OUT` on an element that must stay focusable anyway.

## A dialog for iOS, Android and the browser

`Dialog` from `@baukit/a11y-core/native` is a transparent `Modal` with a panel that fills the window. It
has a spoken name, moves the screen reader or the keyboard focus into the panel, gives the focus back to
`triggerRef`, and calls `onClose` on Android's Back button and on Escape.

```tsx
<Dialog
  label={t('newNote')}
  onClose={askOrClose}
  titleRef={titleRef}
  triggerRef={buttonRef}
  visible={open}
>
  <NoteForm titleRef={titleRef} />
  <Dialog label={t('discard')} nested onClose={keepEditing} visible={open && asking}>
    <DiscardQuestion />
  </Dialog>
</Dialog>
```

On iOS, React Native 0.86 leaves two faults to the caller of a plain `Modal`:

- A `Modal` that opens beside a visible one never appears, and nothing reports it.
- When a `Modal` inside another one closes in the same update as the outer one, the outer one stays on the
  screen.

`Dialog` avoids both with three rules:

- **One after the other.** Set `visible` of one dialog to false and of the next to true in the same update.
  On iOS the next one waits for `onDismiss` of the first. Keep the first one mounted, because iOS reports
  nothing for a removed `Modal`. A dialog that replaces a removed open one in the same update throws an
  error.
- **Never side by side.** A dialog that opens while another one stays open throws an error, on Android and
  in the browser too.
- **A question about an open dialog is `nested`.** Render it as a direct child of the open `Dialog`, beside
  its scroll view. On iOS it is a plain view that fills the dialog, so both can close together. Inside a
  scroll view it would be cut off.

A `Modal` or a menu of another package does not take part in this. Close it before a `Dialog` opens.

## Fields and buttons above the keyboard

An Android app that draws edge to edge keeps its window size when the keyboard opens. The keyboard
then lies over the lower part of the page, and the page has nothing left to scroll. Put a
`KeyboardAwareView` around each page with a text field, use `KeyboardAwareScrollView` as its outermost
scroll view, and put each field that has a button in a `KeyboardGroup` with it:

```tsx
import {
  KeyboardAwareScrollView,
  KeyboardAwareView,
  KeyboardGroup,
} from '@baukit/a11y-core/native';

<KeyboardAwareView>
  <KeyboardAwareScrollView>
    {messages}
    <KeyboardGroup>
      <TextInput multiline onChangeText={setText} value={text} />
      <SendButton />
    </KeyboardGroup>
  </KeyboardAwareScrollView>
</KeyboardAwareView>;
```

- **What stays visible.** The page scrolls until the whole group around the focused field is above the
  keyboard. If the group is taller than the space there, the field alone counts. Groups can lie in each
  other, and the largest one that fits is used. A field without a group counts alone.
- **When the page moves.** It moves when the keyboard opens, when a field gets the focus, and while the
  keyboard is open also when the field grows or the content around it changes.
- **After a scroll by hand.** The page stays there until somebody types, the focused field has a new
  height, a field gets the focus or the keyboard opens again. The first typed character brings back the
  whole group, not only the line with the cursor.
- **A field taller than the space above the keyboard.** The page does not follow its growth, because the
  system keeps the cursor visible. Give a field with many lines a `maxHeight`.

A list gets the same behavior through `renderScrollComponent`. Define the function outside the component.
An inverted list is not supported.

```tsx
const renderScrollView = (props: ScrollViewProps) => <KeyboardAwareScrollView {...props} />;

<FlatList data={rows} renderItem={renderRow} renderScrollComponent={renderScrollView} />;
```

A plain `ScrollView` with `{...keyboardAwareScrollProps}` also works, but its page moves only when the
keyboard opens or a field gets the focus. It does not follow a field that grows.

Each platform makes the room in its own way:

- **Android.** `KeyboardAwareView` measures how much of itself the keyboard covers and adds that as
  bottom padding, so the `ScrollView` ends at the keyboard. A tab bar below the view is not counted
  twice. Where the window itself shrinks, nothing is covered and the padding is zero.
- **iOS.** `KeyboardAwareView` adds no padding. `automaticallyAdjustKeyboardInsets` from the scroll
  props insets the content. Do not add keyboard padding on iOS as well: the scroll view computes its
  inset before the padding moves its lower edge, so the content would move up twice.

`keyboardShouldPersistTaps: 'handled'` is also in the scroll props. Without it the first tap on a
button only closes the keyboard.

A `Modal` has a window of its own, so a `KeyboardAwareView` on the page behind it does not help.
Give each modal with a text field its own. The page behind it then does not scroll.

A dialog has to scroll, not only move up. On a short screen or with large text it is taller than the
space above the keyboard. Make the backdrop the `ScrollView` and center the panel in it:

```tsx
<Dialog label="New name" onClose={close} visible={visible}>
  <KeyboardAwareView>
    <KeyboardAwareScrollView contentContainerStyle={{ flexGrow: 1, justifyContent: 'center' }}>
      <View style={styles.panel}>{fieldsAndButtons}</View>
    </KeyboardAwareScrollView>
  </KeyboardAwareView>
</Dialog>
```

A dialog without a `ScrollView` stays covered on iOS, because the scroll view does the work there.

The open keyboard covers the navigation bar or home indicator. A page that pads its content by the
bottom safe area drops that padding with `useKeyboardOpen()`:

```tsx
const keyboardOpen = useKeyboardOpen();
const paddingBottom = keyboardOpen ? 0 : insets.bottom;
```

`KeyboardAwareView` shrinks after the content has its new padding, and then scrolls its outermost
`ScrollView` or list until the focused field and its group are visible. Android does this by itself only for a field
that was visible before the page shrank. Changed padding or a rotation can move the field further.

While the keyboard covers a `KeyboardAwareView`, its padding replaces `paddingBottom` from `style`.
Set `paddingBottom` there and not through `padding` or on a child if it should go away by itself.

`KeyboardAwareView` moves the page after the keyboard has opened, not frame by frame with it. A
product that needs the animation, a drag that closes the keyboard or a toolbar above it can use
`react-native-keyboard-controller`, which adds a native module.

## A setting that is on or off

The native `Switch` is lower than 44 points on iOS, a tap on the text beside it does nothing, and a screen
reader meets the text and the switch as two elements. `SwitchRow` makes the whole row one control with the
role `switch`:

```tsx
import { SwitchRow } from '@baukit/a11y-core/native';
import { useAsyncAction } from '@baukit/async/react';
import { deriveSwitchColors } from '@baukit/ui-tokens';

const colors = deriveSwitchColors({ card, on: accent, off: muted, knob: '#ffffff' });
const save = useAsyncAction(saveWeeklySummary);

<SwitchRow
  colors={colors}
  hint={t('weeklySummary.hint')}
  label={t('weeklySummary.label')}
  labelStyle={{ color: theme.color.text }}
  onChange={save.run}
  pending={save.state.status === 'running'}
  value={settings.weeklySummary}
/>;
```

- **Size.** The row is at least 44 points high, on Android 48. It grows with the text, and a long label wraps.
  A `style` with a smaller `minHeight` or a fixed `height` takes that away.
- **Screen readers.** They get one element with the label, on or off, disabled, busy and the optional `hint`.
  The hint is also visible below the label.
- **Pending changes.** With `pending` the row is busy and ignores presses. It keeps the focus and still shows
  `value`, so change `value` early if the switch should move at once. `run` of `useAsyncAction` also ignores a
  second tap that arrives before the next render.
- **Colors.** `colors` has a track and a knob for each state. `deriveSwitchColors` returns this shape with
  enough contrast, once per light and dark mode. Colors of your own work as well.
- **Browser.** Enter and Space both change the value. React Native Web itself handles only Enter for a switch.

On Android an external keyboard can stop twice, on the row and on the native switch in it, because React Native
cannot take a native switch out of the focus order. Both stops change the value in the same way.

## Menus

`useRovingMenu` holds the keyboard state of an action menu. It gives the menu one tab stop on an
enabled item, moves focus with the arrow keys while skipping disabled items, wraps at both ends,
and sends Home and End to the first and last enabled items. It renders nothing and never invokes an
action. Escape, Tab containment, the inert background, and focus restoration stay with
`useOverlayA11y`, so call `useRovingMenu` first and pass its `initialFocusRef` on:

```tsx
const menu = useRovingMenu({ active: visible, options: items });
const overlay = useOverlayA11y({
  active: visible,
  containerRef: panelRef,
  initialFocusRef: menu.initialFocusRef,
  onEscape: onClose,
  triggerRef,
});

items.map((item, index) => (
  <Pressable key={item.id} {...menu.itemProps(index)} disabled={item.disabled} />
));
```

`options` only needs `disabled` and `selected`, so the product's item array fits as is. The tab
stop starts on the first selected enabled item, otherwise the first enabled item, and returns there
each time the menu opens. `itemProps(index)` returns the `tabIndex`, `ref`, and `onKeyDown` for one
item; `activeIndex` names the item holding the tab stop.

The single tab stop is for the web. On Android and iOS every enabled item has `tabIndex: 0`, because React
Native on Android turns `-1` into a view that is not clickable, which a switch or a keyboard cannot press.

- With no enabled item, `activeIndex` is null, every item has `tabIndex: -1`, arrow keys do
  nothing, and `initialFocusRef.current` is null. `useOverlayA11y` then focuses the first focusable
  element in the container, so put the close control before the items.
- When the active item is disabled or removed while the menu is open, the tab stop moves to the
  item now at that position if it is enabled, otherwise back to the initial item. If the removed
  item held focus and focus fell to the document body, the hook focuses the new active item.
- A key that comes from a host nested inside an item, such as a text field, is left alone.
- `initialFocusRef` is one stable ref for the life of the component. The hook points it at the
  active item in an effect, and the overlay reads it in a later effect when the menu opens, so both
  hooks must run in the same component with `useRovingMenu` first. Do not swap it for another ref
  while the menu is open: the web trap would re-enter and forget the trigger it restores to.

`nextEnabledMenuIndex(key, currentIndex, options)` is the pure step behind the hook, for a product
that handles keys on the menu container instead. It returns null for keys other than the arrows,
Home, and End, and for a menu without an enabled item. It moves relative to `currentIndex` even
when that item is disabled or gone: an index past the end moves Down to the first enabled item and
Up to the last, and so does `-1`.

Action order, closing before or after an action, async failure recovery, selection meaning, and
copy stay with the product.

## Route focus

WebKit can blur the initiating control to `body` when a router makes the outgoing scene inert.
Create one `createRouteFocusController` at app startup so it can remember the last reachable
focused element. Enter a route with a target getter, then run the returned cleanup when the route
becomes inactive:

```ts
const routeFocus = createRouteFocusController();

const leaveRoute = routeFocus.enterRoute(() =>
  document.querySelector<HTMLElement>('[data-route-heading]'),
);

leaveRoute();
routeFocus.dispose();
```

The controller waits for the destination target to mount and retries on animation frames for up to
1.5 seconds. It waits for inert or hidden return targets to become reachable. It stops if the user
moves focus to another reachable element, and it never focuses a target below `inert`,
`aria-hidden="true"`, or `hidden`.

React Native has no document, so the controller does not apply there. To move VoiceOver or
TalkBack to a destination heading, call `focusAccessibilityElement(headingRef)` from the root
entry once the heading has laid out, for example one animation frame after the route gains focus.
On native it resolves the view tag and calls `AccessibilityInfo.setAccessibilityFocus`. On web it
focuses the element with `preventScroll`. It returns false when the ref is empty, the view is
unmounted, or the web element cannot take focus.

```ts
import { focusAccessibilityElement } from '@baukit/a11y-core';

const frame = requestAnimationFrame(() => {
  focusAccessibilityElement(headingRef);
});
```

## The React Native to DOM boundary

React Native Web renders a `View` as a DOM element, but the `View` type never says so. Every
crossing goes through `dom-boundary`, which checks for the method it needs and returns null
otherwise. `asFocusTarget`, `asFocusContainer`, and `asTreeElement` take a `HostRef` and narrow
it; a native host that has no DOM capability simply yields null instead of throwing. `HostRef` is
`RefObject<object | null>`, which accepts a `View` ref and an element ref without naming either
type.

## Announcements

`announce(message, options)` speaks an outcome without a visible live-region component. Two messages of
the same moment both reach the screen reader, also when the text is the same. Blank messages are dropped.

- Web adds each message as an element of its own to a visually hidden region and removes it after 7
  seconds. The region has `aria-atomic="false"`, so a new message does not repeat the older ones. It has
  the urgency of the last message. The first message creates the region and follows 0.4 seconds later, because
  Chromium does not tell a screen reader on Windows about a polite text that arrives together with its region.
  Render an empty, visually hidden `<div id="baukit-announcer" aria-live="polite"></div>` from the start of the page
  and the first message does not wait.
- iOS gets `announceForAccessibilityWithOptions(message, { queue: true })`, so a message waits for the ones
  before it. With `assertive: true` it gets `announceForAccessibility(message)`, which interrupts them.
- Android gets every message through `announceForAccessibility`. React Native ignores `queue` there and
  passes no urgency, so TalkBack decides whether a message waits or interrupts.

The tests check what reaches the page and the native call. Nobody has listened to two messages in a row
with VoiceOver or TalkBack on a real device yet.

A test that mocks `AccessibilityInfo.announceForAccessibility` for a message without `assertive` has to mock
`announceForAccessibilityWithOptions` instead.

The region's DOM id defaults to `baukit-announcer`. Pass `liveRegionId` to place it under a
product-owned id, and `assertive: true` to interrupt rather than wait for a pause.

`announce` from `@baukit/a11y-core/web` takes the same arguments and is the web half alone, so a
plain React app gets the live region without React Native. It creates the region on the first
call, or adopts an element the product already rendered under that id, and needs no component or
provider. Filtering which messages deserve speech stays in the product: call `announce` only for
the ones that do.

## Reduced motion, groups, and forms

`useReducedMotionPreference` returns `{ reducedMotion, resolved }` and follows preference changes
on both platforms. Web resolves during the first render. The native query is asynchronous, so
`resolved` starts as `false` and becomes `true` whether the query succeeds or fails. Do not start
non-essential motion until it is `true`. `useReducedMotion` remains the boolean form for existing
callers.

The web entry exports both hooks with the same names and return shapes, built on `matchMedia` and
`useSyncExternalStore` alone. They read the media query during the first client render and follow
its `change` events. During server rendering and the hydration render they report
`{ reducedMotion: false, resolved: false }`, then resolve on the client. A host without
`matchMedia` reports no preference, resolved.

`useRovingRadioGroup` gives a radio group a single tab stop and arrow-key movement between its
options, wrapping at both ends and honoring Home and End. `radioProps(index)` returns the
`tabIndex`, `ref`, and `onKeyDown` for one option. On Android and iOS every option has `tabIndex: 0`.

`useEnterToNext` makes Enter walk a web form field by field and submit from the last one.
Multiline fields keep their newline behavior and are skipped along the way. On native it returns
only the `ref`, leaving the platform keyboard alone.

`useSingleFlight` is a synchronous mutex for async UI mutations. React state cannot lock within a
single tick, so a double tap would submit twice. A rejected call resolves to `undefined`, and the
lock is released even when the operation throws.

## Boundaries

`KeyboardAwareView` and `SwitchRow` are the only components in this package. The row brings its layout and takes colors
and text styles from the product. The package ships no copy. It does not decide which
outcomes deserve an announcement, which motion is essential, or what an overlay looks like. Layout
breakpoint arithmetic lives in `@baukit/ui-tokens`, not here.
