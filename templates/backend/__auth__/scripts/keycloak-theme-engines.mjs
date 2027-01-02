import { chromium, webkit } from 'playwright-core';

const CHROMIUM_LAUNCH_ARGS = [
  '--disable-dev-shm-usage',
  '--disable-gpu',
  '--disable-background-networking',
  '--disable-background-timer-throttling',
  '--disable-renderer-backgrounding',
  '--disable-component-update',
  '--disable-extensions',
  '--disable-sync',
  '--metrics-recording-only',
  '--no-first-run',
  '--js-flags=--max-old-space-size=512',
];

/** The browsers that open the sign-in page, one after the other, because the checks change the realm. */
export const ENGINES = [
  { name: 'Chromium', launch: () => chromium.launch({ args: CHROMIUM_LAUNCH_ARGS }) },
  { name: 'WebKit', launch: () => webkit.launch() },
];

/**
 * Whether a person sees the page while a module script of its head is still on the way. Keycloak's
 * inline script with `blocking="render"` waits for that script in WebKit, and WebKit paints nothing
 * until the inline script ran.
 */
export function paintsBeforeModuleScripts(page) {
  return page.context().browser().browserType().name() !== 'webkit';
}

/** Nobody types into a page before its first paint. */
export function waitForFirstPaint(page) {
  return page.waitForFunction(
    () => performance.getEntriesByName('first-contentful-paint').length > 0,
  );
}
