# Prepare a mobile app for the app stores

Generated products with a mobile app carry `mobile/docs/store-checklist.md`, the list to work
through before a submission. This page explains what stands behind its items.

| Requirement | What baukit does | What the product does |
|---|---|---|
| Apple 5.1.1(v), account deletion in the app | The Profile tab links to the deletion screen, which calls `DELETE /me` after a confirmation. | Keep the link reachable when the navigation changes. |
| Google Play account deletion link | The deletion page asks signed-out visitors to sign in and needs no installed app. | Deploy it, set `account_deletion_url.production` and enter it in the Play Console. |
| iOS privacy manifest | `baukit compliance render` writes it from `data-inventory.toml`, and `baukit check` fails when the two disagree. | Classify new columns, declare tracking and decide whether [error reports](compliance.md#declare-error-reports) are linked to a person. |
| Google Play Data safety form | `baukit compliance render` writes the answers. | Copy them into the Play Console. |

## Account deletion

Web and mobile send the same request, `DELETE /me`. [Privacy](privacy.md) describes what the
server erases. The public page depends on the clients a product has:

- With a web app, use `https://<web origin>/?page=delete-profile`. After sign-in the visitor
  returns to that page.
- With only a PWA build of the mobile app, use `https://<pwa origin>/delete-profile`. The host must
  serve `index.html` for that path. The sign-in redirect ends on the start page, where the visitor
  chooses Delete profile again.
- With only native apps, host a page yourself that says how to request deletion.

Put the page of each environment into `data-inventory.toml`:

```toml
[store]
account_deletion_url = { testing = "https://shop-testing.acme.io/?page=delete-profile", production = "https://shop.acme.io/?page=delete-profile" }
```

`compliance/generated/play-data-safety.md` carries the production link. Leave `testing` empty when both
environments share one page. The check requires `https://` URLs and refuses `example.com` and other
reserved names, `localhost` and IP addresses. It cannot tell whether a page exists. The generated
values, a missing production link and one that equals the testing link give a note. They fail once
`baukit.toml` sets `[release] live = true`. Replace them before you submit.

## iOS privacy manifest

The collected data types come from the personal columns and the `[reports]` entries in
`data-inventory.toml`. The required-reason APIs come from `[store].accessed_apis`, because they depend on native code:

```toml
[store]
accessed_apis = [
  { category = "NSPrivacyAccessedAPICategoryUserDefaults", reasons = ["CA92.1"] },
]
```

`mobile/src/privacy-manifest.test.ts` reads the manifests of the installed SDKs and fails when one
declares a reason the app does not. Add the reason to `accessed_apis` and run
`baukit compliance render`. Data that an SDK collects by itself is not in your tables, so compare
the SDK vendor's privacy details with the App Store Connect answers by hand.
