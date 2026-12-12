# Web browser checks

The web template checks failed API calls, navigation and screenshots in the browser, and the `webApp` lint
preset reports links that reload the page.

## Internal links

`baukit/no-reloading-link` is an error in `webApp`. It reports `<a href="/settings">` without an `onClick`.
Replace the `<a>` with your router's link component. Products without a router can copy
`web/src/app-link.tsx` from a product that `baukit new` renders with sign-in.

A link to a page outside the app, such as a static callback page, keeps the `<a>` with a reason:

```tsx
{/* eslint-disable-next-line baukit/no-reloading-link -- the callback page is a separate document */}
<a href="/">Back to the app</a>
```

## Browser specs

Files under `web/e2e` and `web/src` belong to the product, so `baukit` does not change them. To adopt the
specs:

1. Copy `e2e/tests/qa.ts`, `e2e/tests/qa-api-failure.spec.ts` and `e2e/tests/qa-navigation.spec.ts` from a
   product that `baukit new` renders with the same options.
2. Copy `QaException`, `QaScreenshot` and the optional fields `silentCalls`, `reloadingLinks` and
   `screenshots` into the types of `e2e/qa.config.ts`.
3. Run `pnpm test:e2e`. Give each load error a `role="alert"` with a retry button or a link. The template's
   `LoadFailure` in `src/app-panels.tsx` does that.
4. Add a call that may fail silently to `silentCalls`, and a link that reloads on purpose to
   `reloadingLinks`, each with a reason.

The template fixes these bugs, which an existing product may share:

- A failed items load showed the raw error without a retry.
- With sign-in, a failed `/me` load and a failed consent load had no retry, and Retry after a failed
  session refresh did not load the user again.
- The delete-profile link loaded the document again.
- An open dialog stayed open over the next route.
- Muted text and errors had low contrast in the dark theme.

## Screenshots

1. Copy `e2e/playwright.screenshots.config.ts`, `e2e/screenshots/screenshots.spec.ts`,
   `e2e/screenshots/screenshots.css` and `scripts/screenshots.sh`.
2. Add the `test:screenshots` and `test:screenshots:update` scripts to `web/package.json`.
3. List a few key screens and shared components under `screenshots` in `e2e/qa.config.ts`.
4. Run `pnpm test:screenshots:update` and commit `e2e/screenshots/baselines`.

The gate and CI compare the screenshots when `web/e2e/screenshots` exists. They need Docker and the pinned
Playwright image, which has the same version as `@playwright/test`. After a design change, run the update
command again and review each changed image.
