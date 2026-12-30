import { gateReports } from './vitest.gate-reports.js';

interface BrowserInstance<Provider> {
  readonly browser: 'chromium' | 'webkit';
  readonly provider?: Provider;
}

interface BrowserSettings<Provider> {
  readonly enabled: true;
  readonly headless: true;
  readonly provider: Provider;
  readonly instances: BrowserInstance<Provider>[];
}

export const CHROMIUM_LAUNCH_ARGS = [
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

/** Runs a suite in Chromium and WebKit. `playwright` is the one of the package that runs the suite. */
export function inChromiumAndWebkit<Provider>(
  playwright: (options?: { launchOptions: { args: string[] } }) => Provider,
): ReturnType<typeof gateReports> & { readonly browser: BrowserSettings<Provider> } {
  const chromium = playwright({ launchOptions: { args: CHROMIUM_LAUNCH_ARGS } });
  return {
    ...gateReports('browser'),
    browser: {
      enabled: true,
      headless: true,
      provider: playwright(),
      instances: [{ browser: 'chromium', provider: chromium }, { browser: 'webkit' }],
    },
  };
}
