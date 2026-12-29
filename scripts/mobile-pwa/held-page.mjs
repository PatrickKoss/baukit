import { chooseAccount, expectReadyLocalData, startSignIn, storedInBrowser } from './pages.mjs';
import { FIRST, SECOND, HOLD_PATH, REDEEM_PATH } from './server.mjs';

const CODE = 'one-time-7Q2K9XW4';
const TICKET_PATH = `/ticket/${CODE}`;

async function expectNoCodeIn(page, addresses) {
  const found = [...(await storedInBrowser(page)), ...addresses].filter((text) =>
    text.toLowerCase().includes(CODE.toLowerCase()),
  );
  if (found.length > 0) throw new Error(`The browser keeps the code: ${JSON.stringify(found)}`);
}

function expectRequests({ requests }, path, expected) {
  const { length } = requests.filter(({ url }) => url === path);
  if (length !== expected) throw new Error(`${length} requests for ${path}, not ${expected}`);
}

/** A page with a one-time code opens again after the sign-in, for this account only. */
export async function heldPage({ context, server, origin, step }) {
  const page = await context.newPage();
  const addresses = [];
  const ticket = page.getByText(`Ticket ${CODE}`);

  step('open the link without a session');
  await page.goto(`${origin}${TICKET_PATH}`);
  await page.getByTestId('sign-in-screen').waitFor();
  page.on('framenavigated', (frame) => addresses.push(frame.url()));
  await expectNoCodeIn(page, addresses);

  step('leave for the provider');
  await startSignIn(page);
  expectRequests(server, HOLD_PATH, 1);

  step('come back signed in');
  await chooseAccount(page, FIRST);
  await ticket.waitFor();
  if (page.url() !== `${origin}/ticket`) throw new Error(`The address is ${page.url()}`);
  await expectNoCodeIn(page, addresses);
  expectRequests(server, REDEEM_PATH, 0);

  step('redeem the code with a press');
  await page.getByRole('button', { name: 'Redeem ticket' }).click();
  await page.getByText('Ticket redeemed').waitFor();
  expectRequests(server, REDEEM_PATH, 1);

  step('sign in with another account');
  server.endSession();
  await page.goto(origin);
  await startSignIn(page);
  await chooseAccount(page, SECOND);
  await expectReadyLocalData(page);
  if (await ticket.isVisible()) throw new Error('The second account sees the page of the first');
  await expectNoCodeIn(page, addresses);
  expectRequests(server, HOLD_PATH, 1);
  expectRequests(server, REDEEM_PATH, 1);
}
