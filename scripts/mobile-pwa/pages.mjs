import { FREEZE_PATH, FIRST, SECOND } from './server.mjs';

export const STEP_TIMEOUT_MS = 20_000;
const POLL_MS = 100;

export const PARTITION = 'IndexedDB baukit-scoped-';

/** Every entry of localStorage, sessionStorage, IndexedDB and the caches, with the name of its place. */
export function storedInBrowser(page) {
  return page.evaluate(async () => {
    const settled = (request) =>
      new Promise((done, fail) => {
        request.onsuccess = () => done(request.result);
        request.onerror = () => fail(request.error);
      });
    /** `undefined` when the database went after `databases()` named it. */
    const openExisting = (name) => {
      const request = indexedDB.open(name);
      let isNew = false;
      request.onupgradeneeded = () => {
        isNew = true;
        request.transaction.abort();
      };
      return settled(request).catch((error) => {
        if (!isNew) throw error;
      });
    };
    const entries = [
      ...Object.entries(localStorage).map((entry) => `localStorage ${entry.join(' = ')}`),
      ...Object.entries(sessionStorage).map((entry) => `sessionStorage ${entry.join(' = ')}`),
    ];
    for (const { name } of await indexedDB.databases()) {
      const database = await openExisting(name);
      if (database === undefined) continue;
      database.onversionchange = () => database.close();
      entries.push(`IndexedDB ${name}`);
      const stores = [...database.objectStoreNames];
      const snapshot = stores.length === 0 ? undefined : database.transaction(stores);
      const contents = stores.map((store) => {
        const objects = snapshot.objectStore(store);
        return Promise.all([store, settled(objects.getAllKeys()), settled(objects.getAll())]);
      });
      for (const [store, keys, values] of await Promise.all(contents)) {
        entries.push(
          ...keys.map(
            (key, index) => `IndexedDB ${name}/${store} ${JSON.stringify([key, values[index]])}`,
          ),
        );
      }
      database.close();
    }
    for (const name of await caches.keys()) {
      const cache = await caches.open(name);
      for (const request of await cache.keys()) {
        const response = await cache.match(request);
        const headers = JSON.stringify([...request.headers, ...response.headers]);
        const isText = /html|json/u.test(response.headers.get('content-type') ?? '');
        const body = isText ? await response.text() : '';
        entries.push(`caches ${name} ${request.url} ${response.url} ${headers} ${body}`);
      }
    }
    return entries;
  });
}

/** Reads the storage until `accepts` returns true for the entries that `select` keeps. */
export async function untilStored(page, description, select, accepts) {
  const deadline = Date.now() + STEP_TIMEOUT_MS;
  for (;;) {
    const found = select(await storedInBrowser(page));
    if (accepts(found)) return;
    if (Date.now() > deadline) throw new Error(`${description}. Found: ${JSON.stringify(found)}`);
    await page.waitForTimeout(POLL_MS);
  }
}

export async function expectReadyLocalData(page) {
  const status = page.getByText(/^Local data: (ready|blocked)\.$/);
  await status.waitFor();
  const text = await status.textContent();
  if (text !== 'Local data: ready.') throw new Error(`The app shows "${text}"`);
}

/** Waits until the start screen shows the data of `account`, and nothing of the other person. */
export async function expectDataOf(page, account) {
  await page.getByText(account.item, { exact: true }).waitFor();
  await expectReadyLocalData(page);
  await expectNothingOf(page, account === FIRST ? SECOND : FIRST);
}

export async function expectNothingOf(page, { name, profileId, subject, item }) {
  const text = await page.locator('body').textContent();
  const shown = [profileId, subject, item].filter((word) => text.includes(word));
  if (shown.length > 0) throw new Error(`The page shows ${shown.join(', ')} of the ${name} person`);
}

export async function openSignIn(context, origin) {
  const page = await context.newPage();
  await page.goto(origin);
  await page.getByTestId('sign-in-screen').waitFor();
  return page;
}

/** Leaves the app for the page of the provider, where the person chooses an account. */
export async function startSignIn(page) {
  await page.getByTestId('sign-in-screen').waitFor();
  await page
    .getByRole('button', { name: /^(sign in|continue)/i })
    .first()
    .click();
  await page.getByRole('link', { name: FIRST.name }).waitFor();
}

export function chooseAccount(page, { name }) {
  return page.getByRole('link', { name }).click();
}

export async function signIn(page, account) {
  await startSignIn(page);
  await chooseAccount(page, account);
}

export function darkMode(page) {
  return page.getByTestId('settings-appearance').getByRole('radio', { name: 'Dark', exact: true });
}

/** Stops every task of the page, as a browser does with a background tab. Returns how to wake it. */
export async function freeze(page, server) {
  const { arrived, release } = server.hold(FREEZE_PATH);
  const frozen = page.evaluate((path) => {
    const request = new XMLHttpRequest();
    request.open('POST', path, false);
    request.send();
  }, FREEZE_PATH);
  await Promise.race([arrived, frozen]);
  return async () => {
    release();
    await frozen;
  };
}
