import { expect, test, type Browser, type Page } from '@playwright/test';

import { qaConfig } from '../qa.config';
import { ACTIVE_AGENT, OPEN_QUESTION, PENDING_ACTIONS_URL } from '../qa-permissions';
import { expectNoAxeViolations, openRoute, stubApi } from './qa';

const PATH = '/settings/permissions';
const NAME = `Delete an item, "${OPEN_QUESTION.target.name}"`;
const STATES = { approve: 'done', reject: 'rejected' } as const;

/** Answers like the API for every device of one account: the first answer to the question wins. */
class SharedQuestion {
  readonly wins: string[] = [];
  #state: 'pending' | 'done' | 'rejected' = 'pending';

  #question(): object {
    if (this.#state === 'pending') return OPEN_QUESTION;
    const decidedAt = new Date().toISOString();
    return { ...OPEN_QUESTION, target: undefined, state: this.#state, decidedAt };
  }

  async serve(page: Page): Promise<void> {
    await page.route(PENDING_ACTIONS_URL, (route) => route.fulfill({ json: [this.#question()] }));
    for (const verb of ['approve', 'reject'] as const) {
      await page.route(`${PENDING_ACTIONS_URL}/*/${verb}`, (route) => {
        if (this.#state !== 'pending') {
          const details = { state: this.#state };
          const error = { code: 'action_decided', message: 'Decided.', requestId: 'r', details };
          return route.fulfill({ status: 409, json: { error } });
        }
        this.#state = STATES[verb];
        this.wins.push(verb);
        return route.fulfill({ json: this.#question() });
      });
    }
  }
}

const questions = (page: Page) => page.getByRole('region', { name: 'Questions for you' });

async function openDevice(browser: Browser, shared: SharedQuestion): Promise<Page> {
  const context = await browser.newContext();
  const page = await context.newPage();
  await stubApi(page, qaConfig.apiStubs);
  await shared.serve(page);
  await openRoute(page, PATH, true);
  await expect(questions(page).getByText(`Asked by ${ACTIVE_AGENT.label}`)).toBeVisible();
  return page;
}

async function approve(page: Page): Promise<void> {
  await page.getByRole('button', { name: `Approve: ${NAME}` }).click();
  const dialog = page.getByRole('dialog', { name: 'Approve this?' });
  await dialog.getByRole('button', { name: 'Approve' }).click();
}

test.describe('questions of assistants and API tokens', () => {
  test('two devices approve and the second hears that it happened', async ({
    browser,
  }, testInfo) => {
    const shared = new SharedQuestion();
    const first = await openDevice(browser, shared);
    const second = await openDevice(browser, shared);
    await expectNoAxeViolations(first, testInfo, 'open question');

    await approve(first);
    await expect(first.getByText(`Approved: ${NAME}.`)).toBeVisible();
    await expect(questions(first).getByText(/^You approved it on /u)).toBeVisible();
    await expect(questions(first).getByRole('heading', { level: 2 })).toBeFocused();

    await approve(second);
    await expect(questions(second).getByRole('alert')).toContainText('You already approved this');
    await expect(second.getByRole('dialog')).toHaveCount(0);
    await expect(questions(second).getByText(/^You approved it on /u)).toBeVisible();
    expect(shared.wins).toEqual(['approve']);
    await first.context().close();
    await second.context().close();
  });

  test('a rejection on one device ends the question on the other', async ({ browser }) => {
    const shared = new SharedQuestion();
    const first = await openDevice(browser, shared);
    const second = await openDevice(browser, shared);

    await first.getByRole('button', { name: `Reject: ${NAME}` }).click();
    await expect(first.getByText(`Rejected: ${NAME}. Nothing was changed.`)).toBeVisible();
    await approve(second);
    await expect(questions(second).getByRole('alert')).toContainText('You already rejected this');
    await expect(questions(second).getByRole('button')).toHaveCount(0);
    expect(shared.wins).toEqual(['reject']);
    await first.context().close();
    await second.context().close();
  });
});
