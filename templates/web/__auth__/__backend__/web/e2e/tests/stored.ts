import type { Page } from '@playwright/test';

/** All that the browser keeps for the app, with the address and the history entry of the page. */
export const everythingStored = (page: Page): Promise<string> =>
  page.evaluate(async () => {
    const databases = await indexedDB.databases();
    const records = await Promise.all(
      databases.map(
        ({ name }) =>
          new Promise<unknown[]>((resolve, reject) => {
            const opening = indexedDB.open(name ?? '');
            opening.onerror = () => {
              reject(new Error('A database did not open.'));
            };
            opening.onsuccess = () => {
              const database = opening.result;
              const stores = [...database.objectStoreNames];
              if (stores.length === 0) {
                resolve([]);
                return;
              }
              const transaction = database.transaction(stores);
              const reads = stores.map((store) => transaction.objectStore(store).getAll());
              transaction.oncomplete = () => {
                database.close();
                resolve(reads.map((read) => read.result as unknown));
              };
            };
          }),
      ),
    );
    return JSON.stringify([
      Object.entries(localStorage),
      Object.entries(sessionStorage),
      records,
      window.history.state,
      window.location.href,
    ]);
  });
