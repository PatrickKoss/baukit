import type { OAuthInFlightSession } from '@baukit/integrations-client';
import {
  ACCOUNT_A,
  ACCOUNT_B,
  APPROVAL,
  APPROVED_URL,
  COMPLETION,
  ConformanceServer,
  PREVIEW,
  type SuiteConformanceAccount,
} from './conformance-server.js';

export type { SuiteConformanceAccount } from './conformance-server.js';

export interface SuiteConformanceScenario {
  /** Path and query of the page, below `/suite/authorize` or `/suite/linked`. */
  readonly path: string;
  /** The account that is signed in when the page opens. */
  readonly account: SuiteConformanceAccount;
  /** The network. Every request below `/suite/` has to end here with the token it really carries. */
  readonly fetch: (input: string | URL | Request, init?: RequestInit) => Promise<Response>;
  /** The connect that `account` started before. Store it where the product keeps it. */
  readonly inFlight: OAuthInFlightSession | null;
}

export interface SuiteConformancePage {
  /** Replaces the account the way the product does it. The page stays open. */
  signIn(account: SuiteConformanceAccount): Promise<void> | void;
  /** Presses the approve button and does not wait for the answer. */
  approve(): Promise<void> | void;
  /** Waits until pending work and rendering are done, except for an answer the network holds. */
  settle(): Promise<void>;
  /** The text a user can read, without hidden elements. */
  text(): string;
  /** Every address the page left for. */
  navigations(): readonly string[];
  close(): Promise<void> | void;
}

export interface SuiteAccountConformanceAdapter {
  /** The origin of the return URL: the page origin on web, `<scheme>://suite` on native. */
  readonly origin: string;
  open(scenario: SuiteConformanceScenario): Promise<SuiteConformancePage> | SuiteConformancePage;
}

export interface SuiteConformanceTestCase {
  readonly name: string;
  readonly run: () => Promise<void>;
}

interface OpenPage {
  readonly page: SuiteConformancePage;
  readonly server: ConformanceServer;
}

const SETTLE_ATTEMPTS = 50;
const AUTHORIZE_PATH =
  '/suite/authorize?client=alpha&state=conformance-state&code_challenge=conformance-challenge&hint=conformance-hint';
const LINKED_PATH =
  '/suite/linked?state=conformance-nonce&request=conformance-request&code=conformance-code';

function assert(condition: boolean, message: string): asserts condition {
  if (!condition) throw new Error(`suite account conformance: ${message}`);
}

async function settleUntil(
  page: SuiteConformancePage,
  condition: () => boolean,
  message: string,
): Promise<void> {
  for (let attempt = 0; attempt < SETTLE_ATTEMPTS && !condition(); attempt += 1)
    await page.settle();
  assert(condition(), message);
}

function assertNothingForB({ page, server }: OpenPage): void {
  const writes = server.writesOfOthers(ACCOUNT_A);
  assert(writes.length === 0, `sent without the token of the first account: ${writes.join(', ')}`);
  assert(page.navigations().length === 0, 'the browser of the second account was redirected');
  assert(
    !page.text().includes(ACCOUNT_A.displayName),
    'the page shows the name of the first account to the second',
  );
}

async function withPage(
  adapter: SuiteAccountConformanceAdapter,
  kind: 'authorize' | 'linked',
  server: ConformanceServer,
  run: (open: OpenPage) => Promise<void>,
): Promise<void> {
  const page = await adapter.open({
    path: kind === 'authorize' ? AUTHORIZE_PATH : LINKED_PATH,
    account: ACCOUNT_A,
    fetch: server.fetch,
    inFlight:
      kind === 'authorize'
        ? null
        : {
            stateNonce: 'conformance-nonce',
            returnUrl: `${adapter.origin}/suite/linked`,
            createdAt: Date.now(),
          },
  });
  try {
    await run({ page, server });
  } finally {
    await page.close();
  }
}

async function switchDuring(open: OpenPage, route: string, release: () => void): Promise<void> {
  const { page, server } = open;
  await settleUntil(page, () => server.count(route, ACCOUNT_A) === 1, `${route} was not sent`);
  await page.signIn(ACCOUNT_B);
  release();
  await page.settle();
  assertNothingForB(open);
}

async function openQuestion(
  page: SuiteConformancePage,
  account: SuiteConformanceAccount,
): Promise<void> {
  await settleUntil(
    page,
    () => page.text().includes(account.displayName),
    `the consent does not name ${account.displayName}, who is signed in`,
  );
}

const asking = () => new ConformanceServer({ autoApproveForA: false });
const approving = () => new ConformanceServer({ autoApproveForA: true });

function authorizeCases(
  adapter: SuiteAccountConformanceAdapter,
): readonly SuiteConformanceTestCase[] {
  return [
    {
      name: 'the authorize page approves once for the account that opened it',
      run: () =>
        withPage(adapter, 'authorize', approving(), async ({ page, server }) => {
          await settleUntil(page, () => page.navigations().length > 0, 'the page did not redirect');
          assert(page.navigations()[0] === APPROVED_URL, 'the page left for another address');
          assert(server.count(APPROVAL, ACCOUNT_A) === 1, 'the page did not approve exactly once');
        }),
    },
    {
      name: 'the authorize page approves nothing when another account signs in while the preview loads',
      run: () => {
        const server = approving();
        const release = server.hold(PREVIEW);
        return withPage(adapter, 'authorize', server, async (open) => {
          await switchDuring(open, PREVIEW, release);
          await openQuestion(open.page, ACCOUNT_B);
        });
      },
    },
    {
      name: 'the authorize page takes an open question away when another account signs in',
      run: () =>
        withPage(adapter, 'authorize', asking(), async (open) => {
          await openQuestion(open.page, ACCOUNT_A);
          await open.page.signIn(ACCOUNT_B);
          await open.page.settle();
          assertNothingForB(open);
          await openQuestion(open.page, ACCOUNT_B);
          assertNothingForB(open);
        }),
    },
    {
      name: 'the authorize page does not redirect when another account signs in while the approval runs',
      run: () => {
        const server = asking();
        const release = server.hold(APPROVAL);
        return withPage(adapter, 'authorize', server, async (open) => {
          await openQuestion(open.page, ACCOUNT_A);
          await open.page.approve();
          await switchDuring(open, APPROVAL, release);
          await openQuestion(open.page, ACCOUNT_B);
        });
      },
    },
    {
      name: 'the authorize page keeps the question of another account when the first approval is refused late',
      run: () => {
        const server = asking();
        server.refuse(APPROVAL);
        const release = server.hold(APPROVAL);
        return withPage(adapter, 'authorize', server, async (open) => {
          const { page } = open;
          await openQuestion(page, ACCOUNT_A);
          await page.approve();
          await settleUntil(
            page,
            () => server.count(APPROVAL, ACCOUNT_A) === 1,
            'the page did not approve',
          );
          await page.signIn(ACCOUNT_B);
          await openQuestion(page, ACCOUNT_B);
          await page.settle();
          const question = page.text();
          release();
          await page.settle();
          assertNothingForB(open);
          assert(page.text() === question, 'the late refusal changed the page of another account');
        });
      },
    },
  ];
}

function linkedCases(adapter: SuiteAccountConformanceAdapter): readonly SuiteConformanceTestCase[] {
  return [
    {
      name: 'the linked page redeems the code once for the account that started the connection',
      run: () =>
        withPage(adapter, 'linked', asking(), async ({ page, server }) => {
          const redeemed = () => server.count(COMPLETION, ACCOUNT_A);
          await settleUntil(page, () => redeemed() > 0, 'the page did not redeem the code');
          await page.settle();
          assert(redeemed() === 1, 'the page redeemed the code more than once');
        }),
    },
    {
      name: 'the linked page redeems nothing for another account that signs in meanwhile',
      run: () => {
        const server = asking();
        const release = server.hold(COMPLETION);
        return withPage(adapter, 'linked', server, (open) =>
          switchDuring(open, COMPLETION, release),
        );
      },
    },
  ];
}

/**
 * Runs the authorize and the linked page of a product, with its own client and session, while
 * another account signs in. The cases need no test runner.
 */
export function createSuiteAccountConformanceTests(
  adapter: SuiteAccountConformanceAdapter,
): readonly SuiteConformanceTestCase[] {
  return [...authorizeCases(adapter), ...linkedCases(adapter)];
}
