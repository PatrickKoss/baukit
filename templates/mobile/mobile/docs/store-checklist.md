# Store checklist

Work through this list before the first App Store or Google Play submission and again when
`data-inventory.toml` or a native dependency changes. Run `baukit compliance render` first.

## Apple App Store

- [ ] `baukit check data-inventory` passes, so the iOS build carries the privacy manifest that
      `data-inventory.toml` produces.
- [ ] `src/privacy-manifest.test.ts` passes, so the manifest declares the required-reason APIs of
      the installed SDKs.
- [ ] The App Privacy answers in App Store Connect match `compliance/generated/PrivacyInfo.xcprivacy`
      and the data each SDK collects by itself.
{% if context.auth_enabled %}- [ ] Profile, Delete profile deletes a test account in the release build (guideline 5.1.1(v)).
- [ ] App Review has a test account it may delete.
{% endif %}
## Google Play

- [ ] The Data safety form holds the answers from `compliance/generated/play-data-safety.md`.
{% if context.auth_enabled %}- [ ] `[store].account_deletion_url.production` in `data-inventory.toml` holds the public deletion page, and the
      Play Console holds the same URL. {% if context.web %}The web app serves it at `/?page=delete-profile`.{% elif context.pwa %}The PWA serves it at `/delete-profile`.{% else %}This product has no web client, so host a page
      that says how to request deletion.{% endif %}
- [ ] The URL opens in a private browser window and leads to a deleted test account.
{% endif %}
## Both stores

- [ ] `data-inventory.toml` has no `example.com` value left.
- [ ] `[reports.client-errors].linked` in `data-inventory.toml` is `true`, or no log or table can lead from a
      report to a person.
- [ ] `[store].tracking` is true if an SDK tracks users across apps.
- [ ] The listing has a privacy policy URL, an age rating and screenshots.
