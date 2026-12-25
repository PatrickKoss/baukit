import {
  chooseAccount,
  darkMode,
  expectDataOf,
  freeze,
  openSignIn,
  PARTITION,
  signIn,
  startSignIn,
  untilStored,
} from './pages.mjs';
import { FIRST, PAGE_WITHOUT_APP, SECOND } from './server.mjs';

const SHORT_TOKEN_SECONDS = 2;
const REGISTRY_KEY = '.local-data-registry.v1';

/** The database of the account's profile. The registry forgets the name once the data is gone. */
async function partitionOf(page, { profileId }) {
  const storeName = await page.evaluate(
    ([keyEnd, subject]) => {
      const key = Object.keys(localStorage).find((name) => name.endsWith(keyEnd));
      const { namespaces } = JSON.parse(localStorage.getItem(key));
      return namespaces
        .flatMap(({ subjects }) => subjects)
        .find((entry) => entry.subject === subject)?.storeName;
    },
    [REGISTRY_KEY, profileId],
  );
  if (storeName === undefined) throw new Error(`The registry does not name ${profileId}`);
  return `IndexedDB ${storeName}`;
}

function entriesOf({ profileId, subject }, partition) {
  return (entries) =>
    entries.filter(
      (entry) =>
        entry.includes(profileId) || entry.includes(subject) || entry.startsWith(partition),
    );
}

function expectNoDataLeft(page, account, partition) {
  const isGone = (found) => found.length === 0;
  const left = `The deleted ${account.name} person left data`;
  return untilStored(page, left, entriesOf(account, partition), isGone);
}

async function expectPartition(page, account, partition) {
  const missing = `The data of the ${account.name} person is gone`;
  const isThere = (found) => found.includes(partition);
  await untilStored(page, missing, entriesOf(account, partition), isThere);
}

async function saveDarkMode(page, origin, account) {
  await page.goto(`${origin}/settings`);
  await darkMode(page).click();
  await untilStored(
    page,
    `The preference of the ${account.name} person was not saved`,
    entriesOf(account, PARTITION),
    (found) => found.some((entry) => hasPreference(entry, account)),
  );
  await page.goto(origin);
  await expectDataOf(page, account);
}

function hasPreference(entry, { profileId }) {
  return entry.includes('-preferences/') && entry.includes(profileId) && entry.includes('dark');
}

/** Opens two tabs. The second one waits at the provider, so its answer replaces the first account. */
async function twoTabs(context, origin) {
  const tab = await openSignIn(context, origin);
  const other = await openSignIn(context, origin);
  await startSignIn(other);
  return { tab, other };
}

/** Remembers in the page whether it ever shows a word of `account` from now on. */
function watchFor(page, { profileId, subject, item }) {
  return page.evaluate(
    (words) => {
      window.shownWords = [];
      const look = () => {
        const text = document.body.textContent;
        window.shownWords.push(...words.filter((word) => text.includes(word)));
      };
      const changes = { subtree: true, childList: true, characterData: true };
      new MutationObserver(look).observe(document.body, changes);
      look();
    },
    [profileId, subject, item],
  );
}

export async function switchDuringOutage({ context, server, origin, step }) {
  step('sign in as the first person');
  const { tab, other } = await twoTabs(context, origin);
  await signIn(tab, FIRST);
  await expectDataOf(tab, FIRST);

  step('switch the account in the other tab');
  const wake = await freeze(tab, server);
  server.tokenSeconds = SHORT_TOKEN_SECONDS;
  await chooseAccount(other, SECOND);
  await expectDataOf(other, SECOND);

  step('wake the tab without a sign-in server');
  server.outage = true;
  await server.untilTokensExpired();
  const requestsBefore = server.requests.length;
  await wake();
  const retry = tab.getByRole('button', { name: 'Try again', exact: true });
  await retry.waitFor();
  await tab.getByRole('alert').filter({ hasText: 'The server cannot be reached.' }).waitFor();
  await watchFor(tab, FIRST);

  step('retry during the outage');
  const answered = tab.waitForResponse(
    (response) => response.url().endsWith('/auth/session/refresh') && response.status() === 503,
  );
  await retry.click();
  await answered;
  await retry.waitFor();

  step('retry after the outage');
  server.outage = false;
  await retry.evaluateAll((buttons) => {
    for (const button of buttons) button.click();
  });
  await expectDataOf(tab, SECOND);
  const shown = await tab.evaluate(() => window.shownWords);
  if (shown.length > 0) throw new Error(`The tab showed ${shown.join(', ')} after the switch`);
  const callers = server.requests.slice(requestsBefore).flatMap(({ url, headers }) => {
    const claims = Buffer.from(headers.authorization?.split('.')[1] ?? '', 'base64url');
    return claims.toString('utf8').includes(FIRST.subject) ? [url] : [];
  });
  if (callers.length > 0) throw new Error(`The first token still went to ${callers.join(', ')}`);
}

/** Sends what a client says when the API refuses its account, and then what one says without a session. */
function announceErasureAndEnd(page, account) {
  return page.evaluate((refusedAccount) => {
    const accountKey = Object.keys(localStorage).find((key) => key.endsWith(':oidc:account'));
    const prefix = accountKey.slice(0, -':account'.length);
    const generation = Number(localStorage.getItem(`${prefix}:session-sign-in`));
    localStorage.removeItem(accountKey);
    const channel = new BroadcastChannel(`${prefix}:session`);
    const end = { type: 'signed-out', generation };
    channel.postMessage({ ...end, cause: 'cleared', erased: { account: refusedAccount } });
    channel.postMessage({ ...end, cause: 'refresh_rejected' });
  }, account);
}

export async function erasureBehindAnotherEnd({ context, server, origin, step }) {
  step('leave data of the second person');
  const { tab, other } = await twoTabs(context, origin);
  await signIn(tab, SECOND);
  await expectDataOf(tab, SECOND);
  await saveDarkMode(tab, origin, SECOND);
  const kept = await partitionOf(tab, SECOND);

  step('switch to the first person');
  await chooseAccount(other, FIRST);
  await expectDataOf(other, FIRST);
  await expectDataOf(tab, FIRST);
  await saveDarkMode(other, origin, FIRST);
  const deleted = await partitionOf(other, FIRST);
  await expectPartition(other, FIRST, deleted);

  step('report the deletion and another end in one go');
  await other.goto(`${origin}${PAGE_WITHOUT_APP}`);
  const wake = await freeze(tab, server);
  await announceErasureAndEnd(other, server.erase(FIRST));
  await wake();
  await tab.getByTestId('sign-in-screen').waitFor();
  await expectNoDataLeft(tab, FIRST, deleted);
  await expectPartition(tab, SECOND, kept);

  step('open the app again in the other tab');
  await other.goto(origin);
  await other.getByTestId('sign-in-screen').waitFor();
  await expectNoDataLeft(other, FIRST, deleted);
  await signIn(other, SECOND);
  await expectDataOf(other, SECOND);
  await tab.reload();
  await expectDataOf(tab, SECOND);
  await untilStored(
    tab,
    'The second person lost the preference',
    entriesOf(SECOND, kept),
    (found) => found.includes(kept) && found.some((entry) => hasPreference(entry, SECOND)),
  );
}

/**
 * A route handler turns the HTTP cache off, where Chromium keeps a request waiting for an equal one.
 * https://www.chromium.org/developers/design-documents/network-stack/http-cache/
 */
function withoutHttpCache(context) {
  return context.route('**/items', (route) => route.continue());
}

export async function erasureOfUnselectedProfile({ context, server, origin, step }) {
  await withoutHttpCache(context);
  step('sign in as the first person');
  const { tab, other } = await twoTabs(context, origin);
  const answer = server.hold('/items');
  await signIn(tab, FIRST);
  await answer.arrived;
  const deleted = await partitionOf(tab, FIRST);
  await expectPartition(tab, FIRST, deleted);

  step('switch the account in the other tab');
  await chooseAccount(other, SECOND);
  await expectDataOf(other, SECOND);
  await expectDataOf(tab, SECOND);
  const kept = await partitionOf(tab, SECOND);

  step('answer the request of the first person after the deletion');
  server.erase(FIRST);
  answer.release();
  await expectNoDataLeft(tab, FIRST, deleted);
  for (const page of [tab, other]) {
    await expectDataOf(page, SECOND);
    await expectPartition(page, SECOND, kept);
    await page.reload();
    await expectDataOf(page, SECOND);
  }
  await expectNoDataLeft(other, FIRST, deleted);
}
