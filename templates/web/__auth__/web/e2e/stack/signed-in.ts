import { randomUUID } from 'node:crypto';
import { rename, rm } from 'node:fs/promises';

import type { AccountHint } from '@baukit/auth-web';
import { isRecord } from '@baukit/type-guards';
import { request, test as base, type Browser, type BrowserContext } from '@playwright/test';

import { savedSession, storageStatePath, type SavedSession } from './saved-state';
import { signInNewUser } from './session';

/**
 * Takes the session that global setup saved, or `undefined` when another worker has it. Only one
 * worker may have it: each page load replaces the cookie, and a later use of an old one ends the
 * session.
 */
async function claimSavedSession(): Promise<SavedSession | undefined> {
  const claimed = `${storageStatePath}.${randomUUID()}.claimed`;
  try {
    await rename(storageStatePath, claimed);
  } catch (error) {
    if (isRecord(error) && error['code'] === 'ENOENT') return undefined;
    throw error;
  }
  try {
    const reader = await request.newContext({ storageState: claimed });
    const state = await reader.storageState();
    await reader.dispose();
    return savedSession(state);
  } finally {
    await rm(claimed);
  }
}

/** The session of one worker, passed on from test to test with its current cookie. */
class WorkerSession {
  private session: SavedSession | undefined;

  public constructor(
    private readonly browser: Browser,
    private readonly baseURL: string | undefined,
  ) {}

  /** The session as the last test left it, or a new one when there is none or a test signed out. */
  public async current(): Promise<SavedSession> {
    this.session ??= (await claimSavedSession()) ?? (await this.signIn());
    return this.session;
  }

  public async keep(context: BrowserContext): Promise<void> {
    this.session = savedSession(await context.storageState());
  }

  private async signIn(): Promise<SavedSession> {
    const context = await this.browser.newContext({
      ...(this.baseURL === undefined ? {} : { baseURL: this.baseURL }),
      storageState: { cookies: [], origins: [] },
    });
    try {
      await signInNewUser(await context.newPage());
      const session = savedSession(await context.storageState());
      if (session === undefined) throw new Error('the signed-in page has no session to save');
      return session;
    } finally {
      await context.close();
    }
  }
}

/**
 * `test` for specs whose `page` starts signed in. The tests of a worker share one account, `account`.
 * Playwright replaces the worker after a failed test, so a retry signs in anew.
 */
export const test = base.extend<{ account: AccountHint }, { workerSession: WorkerSession }>({
  workerSession: [
    async ({ browser }, use, { project }) => {
      await use(new WorkerSession(browser, project.use.baseURL));
    },
    { scope: 'worker' },
  ],
  account: async ({ workerSession }, use) => {
    await use((await workerSession.current()).account);
  },
  storageState: async ({ workerSession }, use) => {
    await use((await workerSession.current()).storageState);
  },
  context: async ({ context, workerSession }, use) => {
    await use(context);
    await workerSession.keep(context);
  },
});
