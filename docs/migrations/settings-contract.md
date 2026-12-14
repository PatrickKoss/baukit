# Settings and appearance

The templates have one settings page with the same groups on phone and web, a color mode, and two accent
colors that a person picks. The contract lives in `@baukit/preferences-core/settings`.

## The contract

Groups come in this order. A product group goes between notifications and connections and keeps its own
name.

| Group           | Shown when                                |
| --------------- | ----------------------------------------- |
| `appearance`    | always                                    |
| `language`      | always                                    |
| `notifications` | the app sends reminders or notifications  |
| product groups  | the product has them                      |
| `connections`   | people connect apps, tokens or agents     |
| `privacy`       | always                                    |
| `sync`          | the app keeps data on the device          |
| `about`         | always                                    |

The profile menu lists the profile, the app settings, integrations if the app has them, the product's own
entries, and sign out last. The settings have no sign out. The profile ends with the deletion of the
profile.

## Adopt it

1. Add `@baukit/preferences-core` to `web/package.json`. The mobile app already has it.
2. Take the names from `SETTINGS_LABELS` in English, German and Spanish.
3. Give `checkSettingsGroups` the groups that the rendered page shows, and expect an empty list. The tests
   of the templates, `settings-screen.test.tsx` and `settings-page.test.tsx`, read them from the screen.
   The check returns each group that is missing, renamed, duplicated, out of order or not declared for the app.
4. Set `notifies`, `connects` and `syncs` to what the app does. The check then requires those groups.
5. Build the preferences with `appearancePreferenceDefinitions` and keep the last used values with
   `createLastUsedAppearance`, so the first paint and the sign-in page have the right colors.
6. Derive the colors with `deriveAccentRoles` from `@baukit/ui-tokens` and test the presets with
   `checkAccentPresets`. List the file with the presets under `tokenFiles` in `eslint.config.js`, as the
   templates do, because it has raw colors.
7. Change the Maestro flows and Playwright specs that used the theme or analytics control on the start page or
   the sign-out button. Copy `mobile/.maestro/consent.yaml` for an example.

## What changes in the mobile template

- The preference record has `mode`, `primary` and `secondary` in place of `theme`. The app ignores a stored
  `theme`, so the mode starts as `system`.
- `AppThemeProvider` takes `appearance` and `persistAppearance` in place of `mode` and `persistMode`.
  `useTheme()` returns `appearance` and `setAppearance`.
- Use `theme.color.accentText` for text and links and `theme.color.accentControl` for borders and icons.
  `theme.color.accent` is only for backgrounds, because a chosen color does not have to be readable as
  text.
- The mode control and the analytics choice moved from the start page to `/settings`. The start page asks
  for analytics only until the person has chosen.
- The avatar opens a menu instead of the profile.
- With sign-in, the analytics choice of the account shows a loading text until the first read ends. If the
  read fails, the settings offer "Check again". If the profile does not load, the app says so and offers a
  retry. Copy `src/consent.ts`, `src/server-profile.ts`, `src/profile-failure.tsx`, `app/_layout.tsx` and
  `src/settings/analytics-choice.tsx`.
- The settings, telemetry and analytics show the version of `mobile/package.json`.

## What changes in the web template

- `/?page=settings` is the settings page. Its choices stay in the browser.
- `src/main.tsx` sets `data-theme` before the first paint. The app follows the dark mode of the system
  now, which it did not before. Check your own styles in both modes.
- Read the locale with `currentLocale()` from `src/localization/language.ts`, not from
  `navigator.language`.
- Use `--app-color-accent-text` for text and `--app-color-accent-control` for borders and focus rings.
- With sign-in, the settings page shows a loading text until the choice of the account was read, and an error
  with a retry when the session or the account does not load. Before, it said that nobody had chosen, and a
  failed session showed no error there. Copy `src/consent.ts`, `src/consent-notice.tsx` and the settings
  branch of `src/App.tsx`.
- The settings page does not request the items any more. Nothing there shows them, so a failed request had
  no message. Turn off every query that the settings page does not show.
- `qa-route-state` expects a loading text on every route in `e2e/qa.config.ts`. Set `loadsNothing` with the
  reason on a route that loads nothing from the API. The spec then holds every API call open and expects the
  settled page.
- Sign out and the deletion link moved. Sign out is the last entry of the menu, and the profile section
  links to the deletion.
- Telemetry and analytics report the version of `web/package.json`.

## Legal pages

The settings link to a legal page only when you configure its address.

| Page                    | Mobile build                       | Web image                       |
| ----------------------- | ---------------------------------- | ------------------------------- |
| Imprint                 | `EXPO_PUBLIC_IMPRINT_URL`          | `BAUKIT_WEB_IMPRINT_URL`        |
| Privacy policy          | `EXPO_PUBLIC_PRIVACY_POLICY_URL`   | `BAUKIT_WEB_PRIVACY_POLICY_URL` |
| Terms of use            | `EXPO_PUBLIC_TERMS_URL`            | `BAUKIT_WEB_TERMS_URL`          |
| Accessibility statement | `EXPO_PUBLIC_ACCESSIBILITY_URL`    | `BAUKIT_WEB_ACCESSIBILITY_URL`  |

The mobile app shows only `https` addresses. In a cluster, set the web values in `web.runtime` without the
`BAUKIT_WEB_` prefix.
