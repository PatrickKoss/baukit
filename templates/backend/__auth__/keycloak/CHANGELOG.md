# Changelog

## [Unreleased]

## [0.56.0] - 2027-01-02

- `scripts/test-keycloak-theme-patches.sh` starts Chromium in a container inside the network of its Keycloak. It needs no Playwright in the product, no web app and no credentials in the environment. `KEYCLOAK_BROWSER_RUNNER` and `scripts/keycloak-theme-chromium.mjs` are gone. Put your own checks into `scripts/keycloak-theme.local.browser.mjs`.
- The sign-in page tests also run in WebKit, the engine of Safari. `scripts/keycloak-theme-engines.mjs` lists the browsers.
- The sign-in page tests check the color of an error before the form is sent in the theme of the product too.

## [0.55.0] - 2026-12-31

## [0.54.0] - 2026-12-31

- Keycloak's German e-mails use informal "du", matching the sign-in pages. The realm sets `emailTheme` to `baukit-accessible`, and the formal-German check covers the e-mail texts.

## [0.53.0] - 2026-12-29

- `reconcile_keycloak.py` accepts `internationalizationEnabled`, `supportedLocales` and `defaultLocale` in `realmFields`, so a realm that already runs gets the languages of `realm.json`. Copy the script.

## [0.52.0] - 2026-12-25

- The message under an empty field on the sign-in page is red like Keycloak's own errors, also in a theme with its own `styles=`. `accessibility.js` now builds it with Keycloak's PatternFly classes. Copy the script.
- After a wrong password, `accessibility.js` marks the error for screen readers as soon as the page is parsed. Before, it waited for Keycloak's module scripts, so on a slow connection a screen reader could read the error twice and the focus left the field in which a person already typed. The focus now stays there.
- The README names the CSS that a theme with its own focus ring outside the fields needs, so that the "Show" button does not cover the ring.
- "Try another way" and "Sign in with Passkey" have a gap above them on phones too. `theme.properties` of `baukit-accessible` sets `kcMarginTopClass=pf-v5-u-mt-md`. Copy the file. A theme with its own `styles=` inherits the property.
- `scripts/test-keycloak-theme-patches.sh` works when `keycloak` in `compose.yaml` depends on a service with a fixed host port, such as a mail server. Before, the second Keycloak failed with "port is already allocated". Copy the script and drop your own changed copy.
- With "Create account" open in two tabs, the tab that waits for the confirmation of the e-mail address signs in, and the form in the other tab keeps its text. Before, Keycloak's page left the form as soon as it saw the new session and deleted that session on the way, so neither tab signed in. `accessibility.js` stops that check on the registration page. Copy the script.
- `scripts/test-keycloak-theme-patches.sh` names both Keycloak images by digest, so it tests the image that `compose.yaml` runs. `compose.yaml` takes the rebuilt image of 26.8.4 with updated NSS libraries. Copy the script and the digest in `compose.yaml`, which has it twice.
- `scripts/keycloak-theme.browser.mjs` is below the 500 lines that `baukit-lint-audit` allows. The calls to the Keycloak Admin API moved to the new `scripts/keycloak-theme-realm.mjs`. Copy both files.

## [0.51.4] - 2026-12-23

- The sign-in page stays readable when the app asks for another mode than the device has. `theme-preferences.js` set the class for the mode but not the page's `color-scheme`, so the title, labels and footer were white on white in light mode on a dark device. Copy the script.
- The test theme `baukit-accessible-test` loads Keycloak's stylesheet again.
- `scripts/test-keycloak-theme-patches.sh` starts each check in a process group of its own without job control, so it also works without a terminal, as in CI. Copy the script.
- `scripts/test-keycloak-theme-patches.sh` can start its browser through a program you name in `KEYCLOAK_BROWSER_RUNNER`. Without the variable nothing changes. Set it when the test fails now and then with `ERR_NETWORK_CHANGED` or a missing `data-baukit-accessibility-initialized`: Chromium drops requests when another process on the host creates or removes a Docker network. The script calls the program with `--port PORT -- COMMAND`, where `PORT` is Keycloak's port on `127.0.0.1`. `scripts/loopback_relay.py` in the baukit checkout fits. It gives the browser a network of its own with only that port, and needs Linux with unprivileged user namespaces. Copy the script, then run `KEYCLOAK_BROWSER_RUNNER=<baukit>/scripts/loopback_relay.py make keycloak-theme-browser-test`.

## [0.51.3] - 2026-12-20

## [0.51.2] - 2026-12-20

## [0.51.1] - 2026-12-19

## [0.51.0] - 2026-12-18

## [0.50.0] - 2026-12-17

## [0.49.3] - 2026-12-17

## [0.49.2] - 2026-12-16

## [0.49.1] - 2026-12-16

## [0.49.0] - 2026-12-15

## [0.48.0] - 2026-12-14

## [0.47.1] - 2026-12-14

## [0.47.0] - 2026-12-14

## [0.46.0] - 2026-12-14

- `theme-preferences.js` of `baukit-accessible` writes black or white on a brand color, whichever has more
  contrast. It wrote `#0F172A` before, which fell to 3.9:1 on some colors.

## [0.45.0] - 2026-12-13

## [0.44.0] - 2026-12-12

## [0.43.2] - 2026-12-12

## [0.43.1] - 2026-12-12

## [0.43.0] - 2026-12-11

## [0.42.0] - 2026-12-11

## [0.41.1] - 2026-12-08

## [0.41.0] - 2026-12-07

## [0.40.0] - 2026-12-06

## [0.39.0] - 2026-12-05

## [0.38.0] - 2026-12-04

## [0.37.0] - 2026-12-03

## [0.36.1] - 2026-12-02

## [0.36.0] - 2026-12-01

## [0.35.1] - 2026-12-01

## [0.35.0] - 2026-12-01

## [0.34.1] - 2026-11-29

## [0.34.0] - 2026-11-29

## [0.33.0] - 2026-11-28

## [0.32.0] - 2026-11-27

## [0.31.0] - 2026-11-26

## [0.30.6] - 2026-11-26

## [0.30.5] - 2026-11-26

## [0.30.4] - 2026-11-25

## [0.30.3] - 2026-11-24

## [0.30.2] - 2026-11-24

## [0.30.1] - 2026-11-24

## [0.30.0] - 2026-11-23

## [0.29.0] - 2026-11-23

## [0.28.8] - 2026-11-22

## [0.28.7] - 2026-11-22

## [0.28.6] - 2026-11-22

## [0.28.5] - 2026-11-22

## [0.28.4] - 2026-11-19

## [0.28.3] - 2026-11-19

## [0.28.2] - 2026-11-18

## [0.28.1] - 2026-11-18

- The backend client holds the `kc-admin-api` client scope, which Keycloak 26.8.2 requires for Admin REST API tokens. MCP realms declare the scope in `clientScopes`.

## [0.28.0] - 2026-11-17

## [0.27.4] - 2026-11-17

## [0.27.3] - 2026-11-17

## [0.27.2] - 2026-11-17

## [0.27.1] - 2026-11-17

## [0.27.0] - 2026-11-17

## [0.26.7] - 2026-11-17

## [0.26.6] - 2026-11-17

## [0.26.5] - 2026-11-17

## [0.26.4] - 2026-11-16

## [0.26.3] - 2026-11-16

## [0.26.2] - 2026-11-16

## [0.26.1] - 2026-11-16

## [0.26.0] - 2026-11-16

## [0.25.2] - 2026-11-13

## [0.25.1] - 2026-11-13

## [0.25.0] - 2026-11-13

## [0.24.0] - 2026-11-12

## [0.23.0] - 2026-11-12

## [0.22.0] - 2026-11-11

## [0.21.0] - 2026-11-10

## [0.20.0] - 2026-11-10

- `reconcile_keycloak.py` can reconcile the realm `smtpServer` field when `realmFields` selects it. Only `host`, `port`, `from`, `fromDisplayName`, `replyTo`, `ssl` and `starttls` are accepted. `password`, `user`, `auth` and any other key fail validation.

## [0.19.2] - 2026-11-08

## [0.19.1] - 2026-11-08

## [0.19.0] - 2026-11-07

## [0.18.3] - 2026-11-07

## [0.18.2] - 2026-11-06

## [0.18.1] - 2026-11-05

{% if context.auth_clerk %}- The Clerk clients add a `clerk sign-in time` mapper that emits `session_created_at` from the session's `AUTH_TIME` note.

{% endif %}## [0.18.0] - 2026-11-05

## [0.17.1] - 2026-11-03

## [0.17.0] - 2026-11-02

## [0.16.0] - 2026-11-02

- `--auth clerk` and `--auth workos` products get the development realm, reconciler and `make dev` Keycloak. Their public clients use only the `basic` scope and hardcoded-claim mappers, so access tokens carry the provider's claim names and no `aud`. A new `<app>-local` PKCE client serves scripts and the `local_realm` test. Existing Clerk and WorkOS products copy `keycloak/`, the compose `keycloak` service and the `config/local.toml` issuer, JWKS and client settings from a fresh generation.

## [0.15.0] - 2026-11-02

## [0.14.1] - 2026-11-01

## [0.14.0] - 2026-11-01

## [0.13.0] - 2026-10-31

## [0.12.2] - 2026-10-31

## [0.12.1] - 2026-10-31

## [0.12.0] - 2026-10-30

## [0.11.3] - 2026-10-28

## [0.11.2] - 2026-10-28

## [0.11.1] - 2026-10-24

## [0.11.0] - 2026-10-22

## [0.10.32] - 2026-10-21

## [0.10.31] - 2026-10-20

- Release the coordinated baukit 0.10.31 train.

## [0.10.30] - 2026-10-20

- Release the coordinated baukit 0.10.30 train.

## [0.10.29] - 2026-10-15

## [0.10.28] - 2026-10-14

## [0.10.27] - 2026-10-14

## [0.10.26] - 2026-10-13

## [0.10.25] - 2026-10-13

## [0.10.24] - 2026-10-13

## [0.10.23] - 2026-10-12

## [0.10.22] - 2026-10-12

## [0.10.21] - 2026-10-12

## [0.10.20] - 2026-10-12

## [0.10.19] - 2026-10-11

## [0.10.18] - 2026-10-11

## [0.10.17] - 2026-10-11

## [0.10.16] - 2026-10-11

## [0.10.15] - 2026-10-11

## [0.10.14] - 2026-10-11

## [0.10.13] - 2026-10-10

## [0.10.12] - 2026-10-10

## [0.10.11] - 2026-10-10

## [0.10.10] - 2026-10-10

## [0.10.9] - 2026-10-10

## [0.10.8] - 2026-10-09

## [0.10.7] - 2026-10-09

## [0.10.6] - 2026-10-09

## [0.10.5] - 2026-10-08

## [0.10.4] - 2026-10-08

- Reconcile MCP protocol mappers and callback URIs exactly. Remove stale audiences and preserve callback order returned by Keycloak.

## [0.10.3] - 2026-10-08

## [0.10.2] - 2026-10-08

## [0.10.1] - 2026-10-08

## [0.10.0] - 2026-10-08

- Move shipped notes out of Unreleased into their release sections.

## [0.7.3] - 2026-10-05

- Reconcile confidential backend clients without browser redirects. Keep creation secrets and preserve rotated secrets on existing clients.

## [0.7.1] - 2026-10-04

- Allow development reconciliation of `verifyEmail` and `resetPasswordAllowed`.

## [0.7.0] - tag v0.7.0

baukit 0.7.0
2026-10-04

- Grant and reconcile manage-users for backend account deletion.

## [0.5.0] - tag v0.5.0

baukit 0.5.0
2026-09-28

- Add `js/theme-preferences.js` to `baukit-accessible`. It reads an `ap1` appearance hint from the OAuth `state`, or from `client_data` after a form post, pins light or dark mode, and exposes the app's colors as `--baukit-auth-primary`, `--baukit-auth-secondary`, and `--baukit-auth-on-primary`.

## [0.3.0] - tag v0.3.0

baukit 0.3.0
2026-09-04

- Add the script-only `baukit-accessible` child theme, a neutral child fixture, generated realm selection, a read-only Compose mount, and pinned Keycloak browser tests.
- Add an explicit development-realm policy declaration and policy validator.
- Add an idempotent Keycloak reconciler for retained development volumes.
- Change the fresh development user password to `development-password` so it meets the generated minimum length. Existing volumes keep their current password unless reset explicitly.
