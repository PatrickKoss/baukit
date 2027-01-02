# @baukit/preferences-core

## Unreleased

## 0.56.0

### Minor Changes

- Release the coordinated baukit 0.56.0 train.

## 0.55.0

### Added

- `PreferenceController.getStoredValues()` returns the values that the store last answered, without a change that is still being saved. A controller of your own needs it too.

### Minor Changes

- Release the coordinated baukit 0.55.0 train.

## 0.54.0

### Minor Changes

- Release the coordinated baukit 0.54.0 train.

## 0.53.0

### Minor Changes

- Release the coordinated baukit 0.53.0 train.

## 0.52.0

### Breaking

- `PreferenceController` has the new method `refresh()`. A fake or an implementation of your own needs it.

### Added

- `refresh()` reads the store again and shows what something else wrote to it, such as a sync. An update that starts before or during the read wins for its keys. `onVisibleChange` runs only when a value differs, no side effect runs, and `status` stays. A failed read keeps the shown values and rejects.

### Fixed

- In the `optimistic` mode, a write waits for the earlier writes to the same preference. Before, two quick changes could reach the store in the wrong order, and it kept the first choice.
- A late answer no longer overwrites a newer value. A failed write takes back only its own change. Before, it brought back all values from before the write, so another change disappeared from the screen.
- A failed `hydrate()` keeps values that are newer than its read and sets only the others to their defaults.
- The persisted side effect of a preference runs only for the last write to it.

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

- Add `appearancePreferenceDefinitions` for the color mode and two accent colors, and `createLastUsedAppearance` for the
  first paint.
- Add `@baukit/preferences-core/settings` with the groups, order and names of a settings screen and
  `checkSettingsGroups`.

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

- Release the coordinated baukit 0.10.31 train.

## 0.10.30

### Patch Changes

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

- Release the coordinated baukit 0.6.0 train.

## 0.5.2

### Patch Changes

- Release the coordinated baukit 0.5.2 train.

## 0.5.1

### Patch Changes

- Release the coordinated baukit 0.5.1 train.

## 0.5.0

### Minor Changes

- 8d268e1: Add a `default` export condition next to `import` on every export except the ESM-only `./vitest` subpaths. Jest and other CommonJS-condition resolvers now find `@baukit/*` without a `moduleNameMapper`. Each package's `test` script packs the package and resolves every export under `require` conditions from the archive.
- Release the coordinated baukit 0.5.0 train.

## 0.4.0

### Minor Changes

- Release the coordinated baukit 0.4.0 train.

## 0.3.0

### Minor Changes

- Release the coordinated baukit 0.3.0 train.
- 191db25: Add an opt-in serialized preference update mode with committed visibility and pending-count state.

## 0.2.1

### Patch Changes

- Release the coordinated baukit 0.2.1 train.

## 0.2.0

### Minor Changes

- Release the coordinated baukit 0.2.0 train.

## 0.1.2

### Patch Changes

- Release the coordinated baukit 0.1.2 train.

## 0.1.1

### Patch Changes

- Release the coordinated baukit 0.1.1 train.

## 0.1.0

### Minor Changes

- First public release of `@baukit/preferences-core`.
