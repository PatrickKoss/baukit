# Random UI exploration

`make ui-explore` clicks and types at random in the web app and checks properties that hold on every
screen. [Frontend](../guide/frontend.md#explore-the-ui-at-random) explains the command.
`.github/workflows/ui-explore.yml` runs it every week, and no pull request waits for it. Until you
finish the steps below, that workflow fails.

The template owns the workflow, `make/baukit.mk`, `web/scripts/ui-explore.mjs` with its test, and the files in
`web/e2e/explore/` except `spec.ts`. `baukit check template-files` fails until they are there. They
import `@antithesishq/bombadil`, so do steps 1 to 5 in the upgrade commit, or the type check of `web/e2e`
fails.

1. Copy these files from a render, as [Upgrading](../guide/upgrading.md#apply-template-changes) describes.
2. Add `"@antithesishq/bombadil": "0.8.1"` to the dev dependencies of `web/package.json` and install.
3. Create `web/e2e/explore/spec.ts`. This file is yours, and no check compares it with the template:

   ```ts
   import { englishCatalog } from '../../src/localization/en.ts';
   import { noKeysOf } from './texts.ts';

   export * from './properties.ts';

   export const noTranslationKeys = noKeysOf(englishCatalog);
   ```

   Pass your own catalog object to `noKeysOf`, or leave that property out.
4. Write the file extension in every relative import that `spec.ts` and `e2e/qa.config.ts` reach, as in
   `'../src/product.ts'`. Bombadil does not resolve an import without it.
5. Export the type `QaConfig` from `e2e/qa.config.ts`, because `web/e2e/explore/stubs.ts` imports it. An older
   config has `qaConfig` without the type. Copy the interface `QaConfig`, and each `Qa*` type that it names and
   your file lacks, from the template. Then write `export const qaConfig: QaConfig = {`.
6. Add `'e2e/explore/*.test.ts'` to `include` in `web/vitest.config.ts`, and `scripts/ui-explore.test.mjs`
   to the `test:scripts` script of `web/package.json`.
7. Run `make ui-explore`. Products without a backend have no root `Makefile` and run
   `make -f make/baukit.mk ui-explore`.
8. Add each path that `everyApiCallHasAStub` reports to `apiStubs` in `e2e/qa.config.ts`. The template now
   stubs the telemetry relay, `/me/consents/*`, the sign-out of the browser session and the discovery
   document of the identity provider.

`ui-explore.mjs` has no replay option, because 0 of 11 replays with Bombadil 0.8.1 showed the violation again.

## Failed sign-in

With sign-in, the template ignored a sign-in that could not start, for example because the identity
provider was down. The button did nothing, and the browser reported an unhandled rejection. Copy `signIn`
from `useAuthSession` in `web/src/auth-session.ts`, call it in `identity-panel.tsx` and `App.tsx`, and copy
`web/e2e/tests/qa-sign-in.spec.ts`. The page then says "Could not open sign-in. Try again."

## Detail link of a signed-out visitor

A signed-out visitor who opened a detail link such as `/?item=ID` saw "Loading detail" forever, because the
page loads items only after sign-in. Render `ItemDetail` in `web/src/App.tsx` only when `partition` is
defined, and copy `web/e2e/tests/qa-signed-out.spec.ts`. It opens every route state of `e2e/qa.config.ts`
that has `authenticated: true` while signed out and expects the sign-in button. Do the same for your own
detail pages.
