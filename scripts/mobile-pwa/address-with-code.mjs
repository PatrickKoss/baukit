import {
  chooseAccount,
  expectReadyLocalData,
  signIn,
  startSignIn,
  storedInBrowser,
} from './pages.mjs';
import { FIRST, WORKER_PATH } from './server.mjs';

const CODE = 'one-time-7Q2K9XW4';
const INVITE_PATH = `/invite/${CODE}`;

const holdsCode = (text) => text.toLowerCase().includes(CODE.toLowerCase());

async function expectNoStoredCode(page) {
  const found = (await storedInBrowser(page)).filter(holdsCode);
  if (found.length > 0) throw new Error(`The browser stores the code: ${JSON.stringify(found)}`);
}

/** The browser asks for the address itself when a person opens it. Nothing else may send the code. */
function expectNoSentCode({ requests }, opened) {
  const sent = requests.filter((request) => holdsCode(JSON.stringify(request)));
  const isPageLoad = ({ method, url, headers, body }) =>
    method === 'GET' && url === INVITE_PATH && !holdsCode(JSON.stringify([headers, body]));
  const others = sent.filter((request) => !isPageLoad(request));
  if (others.length > 0) throw new Error(`A request sends the code: ${JSON.stringify(others)}`);
  if (sent.length > opened) {
    throw new Error(`${sent.length} requests for the address after ${opened} page loads`);
  }
}

export async function addressWithCode({ context, server, origin, step }) {
  let opened = 0;
  const openInvitation = async (page) => {
    opened += 1;
    await page.goto(`${origin}${INVITE_PATH}`);
    if (!(await page.evaluate(() => navigator.serviceWorker.controller !== null))) {
      throw new Error('No service worker answers the page');
    }
  };
  const expectNoCode = async (...pages) => {
    for (const page of pages) await expectNoStoredCode(page);
    expectNoSentCode(server, opened);
  };

  step('install the service worker');
  const tab = await context.newPage();
  const other = await context.newPage();
  await tab.goto(origin);
  await tab.evaluate(async (path) => {
    await navigator.serviceWorker.register(path);
    await navigator.serviceWorker.ready;
  }, WORKER_PATH);

  step('open the address in two tabs without a session');
  for (const page of [tab, other]) {
    await openInvitation(page);
    await page.getByTestId('sign-in-screen').waitFor();
  }
  await expectNoCode(tab, other);

  step('leave for the provider');
  await startSignIn(tab);
  await expectNoCode(tab, other);

  step('sign in');
  await chooseAccount(tab, FIRST);
  await expectReadyLocalData(tab);
  await expectNoCode(tab, other);

  step('open the address with a session');
  for (const page of [tab, other]) {
    await openInvitation(page);
    await page.getByText(`Invitation ${CODE}`).waitFor();
  }
  await expectNoCode(tab, other);

  step('sign out and in again from the address');
  server.endSession();
  await tab.reload();
  opened += 1;
  await tab.getByTestId('sign-in-screen').waitFor();
  await expectNoCode(tab, other);
  await signIn(tab, FIRST);
  await expectReadyLocalData(tab);
  await expectNoCode(tab, other);
}
