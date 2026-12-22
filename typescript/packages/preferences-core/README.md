# `@baukit/preferences-core`

`@baukit/preferences-core` defines typed preferences and their update behavior. Products provide
the definitions, storage adapter, and any effects caused by a change.

## Update modes

Each definition supplies a key, default value, normalizer, and scope. Hydration reads the store,
normalizes every stored field, and fills omitted fields from their definitions.

The default `optimistic` mode makes a local update visible immediately, then writes it as a patch.
If the write fails, the controller restores the previous visible values and records the error.
Writes to different preferences may overlap. A write waits for the earlier writes to the same
preference, so the store ends with the last choice. This remains the default for compatibility.

Set `updateMode: "serialized"` when each update must start from the latest committed values:

```ts
const controller = createPreferenceController({
  definitions,
  store,
  updateMode: 'serialized',
  onVisibleChange: (values) => renderPreferences(values),
});
```

Serialized mode runs one patch at a time. It keeps committed values visible while writes are
pending and returns `SerializedPreferenceControllerState` from `getState()`. Its `pendingCount`
includes the active write and every queued write. `onVisibleChange` also runs when this count
changes, even when the values argument has not changed. A failed write leaves committed values
unchanged. The next patch still runs and uses the last successful result.

Call `switchIdentity` with the next identity's store when the authenticated subject changes. The
controller publishes defaults before it starts the new read. A slow read or write for the old
identity cannot put that identity's preferences back into visible state, and a reported
side-effect failure that belongs to the replaced identity does not land on the new one.

Call `stop()` when whatever owns `onVisibleChange` goes away, such as a React provider
unmounting. In-flight work still settles and `getState()` stays accurate; the callback just stops
firing. In serialized mode, queued writes continue against their captured store without publishing
after `stop()`. Consumers do not need their own mounted flag around `onVisibleChange`.

In serialized mode, an identity switch cancels queued writes for the old identity. In optimistic
mode, a waiting write still goes to the store of the identity that made it. A write already sent
to the old store may settle, but it cannot publish values or start an old queued patch against the
new store.
A cancelled queued update and a successful stale in-flight update resolve to the current
identity's values. A failed in-flight store call still rejects with its store error.

## Values from a sync

Call `refresh()` after something other than the controller wrote to the store, such as a sync run.
Without it, a synced value shows only after the next `hydrate()`.

- An update that starts before or during the read wins for its keys. The other keys take the stored
  values.
- `onVisibleChange` runs only when a value differs by `Object.is`. A normalizer that returns a new
  object each time counts as a change.
- No `sideEffect` runs, and `status` stays as it is.
- A failed read keeps the shown values and rejects.
- A read that started before `switchIdentity` publishes nothing and resolves to the values of the
  current identity.

## Wire values

Wire codecs distinguish three states by checking whether a payload owns a field:

- absent means an older peer did not send the setting, so no patch is made;
- null means the peer explicitly cleared a nullable setting;
- value contains the setting's decoded value.

An optional TypeScript property does not carry this distinction by itself.

## Side-effect ordering

The default policy is `after-persistence`. Locale changes, permission prompts, reminder
rescheduling, analytics changes, and network-query enablement should run only after the local
write succeeds. Every hook declares `onError: "report" | "ignore"`. A reported effect error stays
in controller state, while the persisted and visible preference remains unchanged.

Some visual changes need an immediate preview. A definition can opt into
`preview-with-rollback`, provide the preview operation, and provide its inverse. The controller
runs that rollback if preview or persistence fails. Its optional `afterPersistence` hook still
runs only after the write.

## Migration

Existing callers do not need to change. Calls without `updateMode` still use optimistic visibility
and may have overlapping store writes to different preferences. Callers that currently maintain
their own write queue can set `updateMode: "serialized"`, read `pendingCount` from `getState()`, and
remove that queue. Their UI must expect committed visibility while updates are pending.

## Appearance

`appearancePreferenceDefinitions` returns the definitions for the color mode and two accent colors. Spread them into
the product's registry. An unknown mode becomes `system` and an unknown color becomes the product's default.

```ts
import {
  appearancePreferenceDefinitions,
  definePreferenceRegistry,
} from '@baukit/preferences-core';

const appearance = appearancePreferenceDefinitions({
  presets: ['blue', 'plum', 'moss'],
  defaults: { primary: 'blue', secondary: 'moss' },
  scope: 'synced',
});
const definitions = definePreferenceRegistry<Preferences>({ ...appearance, language });
```

The stored value is a preset id. Set `customColors: true` to accept any `#rrggbb` color as well. Turn the color into
readable roles with `deriveAccentRoles` from `@baukit/ui-tokens`.

`createLastUsedAppearance` keeps the last mode and colors on the device, so the first paint and the sign-in page match
the app before any account data loads. It writes these three values and drops every other field. The storage must be
synchronous. A failed read gives the defaults and calls `onFailure`.

```ts
const lastUsed = createLastUsedAppearance({
  storage: {
    getItem: (key) => window.localStorage.getItem(key),
    setItem: (key, value) => window.localStorage.setItem(key, value),
  },
  key: 'my-product:appearance',
  definitions: appearance,
  onFailure: reportError,
});
applyAppearance(lastUsed.read());
```

## Settings screen contract

`@baukit/preferences-core/settings` holds what settings screens of all products have in common: the ids, the order and
the English, German and Spanish names of the groups, and the texts of the profile menu and the shared fields. It
renders nothing.

The groups appear in this order. Product groups go between notifications and connections, under their own names.

| Group           | Shown by                                       |
| --------------- | ---------------------------------------------- |
| `appearance`    | Every app                                      |
| `language`      | Every app                                      |
| `notifications` | Apps with reminders or push                    |
| Product groups  | The product decides                            |
| `connections`   | Apps that connect other apps, tokens or agents |
| `privacy`       | Every app                                      |
| `sync`          | Apps that keep data on the device and sync it  |
| `about`         | Every app                                      |

Check the product's list in a test, once per language. `checkSettingsGroups` returns each missing, renamed, repeated or
misplaced group with a message. It needs no test framework and loads in Vitest and Jest.

```ts
import { checkSettingsGroups } from '@baukit/preferences-core/settings';

expect(
  checkSettingsGroups({
    app: { notifies: true, connects: false, syncs: true },
    locale: 'de',
    groups: settingsGroups('de'),
  }),
).toEqual([]);
```

Sign out is the last entry of the profile menu. It does not belong in the settings.

## Storage adapter tests

Adapters implement `PreferenceStore.read` and `PreferenceStore.patch`. Import
`describePreferenceStoreContract` from `@baukit/preferences-core/vitest` to run the shared Vitest
contract. That subpath is ESM-only and has no `default` condition, so Jest cannot resolve it.
`InMemoryPreferenceStore` is suitable for tests and small in-process consumers.

`RepositoryPreferenceStore` (or `createRepositoryPreferenceStore`) adapts a repository keyed by a
subject id, which is how most products already store a settings row. Give it the repository, the
subject id, and the two projections:

```ts
const store = createRepositoryPreferenceStore({
  repository: repositories.settings,
  subjectId: userId,
  toValues: (record) => ({ mode: record.theme, accent: record.accent_color }),
  toRecordPatch: (patch) => ({
    ...(patch.mode === undefined ? {} : { theme: patch.mode }),
    ...(patch.accent === undefined ? {} : { accent_color: patch.accent }),
  }),
});
```

`toRecordPatch` must omit keys the patch does not carry, so an untouched preference is never
written back. `read` resolves to `undefined` when the repository returns `null` or `undefined` for
that subject, which is what makes the controller fall back to definition defaults.

## Boundaries

This package does not generate SQL, choose a storage schema, run migrations, or render a settings
interface. Products still decide which preferences exist, where each scope is stored, what users
see, and how synchronized payloads reach a server.
