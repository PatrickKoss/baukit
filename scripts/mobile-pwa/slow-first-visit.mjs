import { untilStored } from './pages.mjs';
import { START_PAGE, WORKER_PATH } from './server.mjs';

const LATE_PAGE = '/settings';
/** Longer than the worker needs to install and claim, so the page comes after both. */
const LATE_ANSWER_MS = 1_000;

const loadedScripts = (page) =>
  page.evaluate(() => [...document.scripts].map(({ src }) => src).filter((src) => src !== ''));

export async function slowFirstVisit({ context, server, origin, step }) {
  step('install the service worker while another page is asked for');
  const first = await context.newPage();
  await first.goto(origin);
  await first.getByTestId('sign-in-screen').waitFor();
  const install = server.hold(START_PAGE);
  await first.evaluate((path) => void navigator.serviceWorker.register(path), WORKER_PATH);
  await install.arrived;
  const latePage = server.hold(LATE_PAGE);
  const page = await context.newPage();
  const opened = page.goto(`${origin}${LATE_PAGE}`);
  await latePage.arrived;
  install.release();
  await page.waitForTimeout(LATE_ANSWER_MS);
  latePage.release();
  await opened;
  await page.getByTestId('sign-in-screen').waitFor();

  step('store the files of the late page');
  const scripts = await loadedScripts(page);
  if (scripts.length === 0) throw new Error('The page names no script');
  await untilStored(
    page,
    `The worker does not store ${scripts.join(', ')}`,
    (entries) => entries.filter((entry) => entry.startsWith('caches ')),
    (found) => scripts.every((src) => found.some((entry) => entry.includes(` ${src} `))),
  );

  step('open the late page without a network');
  await server.stop();
  await page.reload();
  await page.getByTestId('sign-in-screen').waitFor();
}
