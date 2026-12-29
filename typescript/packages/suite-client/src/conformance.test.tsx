// @vitest-environment jsdom
import { createApiFetch } from '@baukit/api-runtime';
import { act, cleanup, render } from '@testing-library/react';
import { type ReactNode } from 'react';
import { afterEach, describe, expect, it } from 'vitest';
import {
  createSuiteAccountConformanceTests,
  type SuiteAccountConformanceAdapter,
  type SuiteConformanceAccount,
  type SuiteConformanceScenario,
} from './conformance.js';
import { createSuiteRuntime, suiteFetchTransport, type SuiteRuntime } from './index.js';
import { SuiteRuntimeProvider, useSuiteAuthorize, useSuiteLinked } from './react.js';
import { memoryOAuthStorage, ORIGIN } from './test-support/fixture.js';
import { settled } from './test-support/page.js';

interface Product {
  /** Whether the client keeps to the account it was built for and the runtime follows the session. */
  readonly bound: boolean;
}

afterEach(cleanup);

function Authorize({ query, name }: { readonly query: string; readonly name: string }): ReactNode {
  const { state, displayName, approve } = useSuiteAuthorize({
    query,
    restoring: false,
    signedIn: true,
    auth: {
      signIn: () => Promise.resolve(),
      signOut: () => Promise.resolve(),
      displayName: () => Promise.resolve(name),
    },
  });
  if (state.type !== 'consent') return state.type;
  return (
    <button type="button" onClick={() => void approve()}>
      Connect as {displayName}
    </button>
  );
}

function Linked({ url }: { readonly url: string }): ReactNode {
  return useSuiteLinked({
    url,
    restoring: false,
    signedIn: true,
    auth: { signIn: () => Promise.resolve() },
    onConnectedApps: () => undefined,
  }).state.type;
}

function adapterOf({ bound }: Product): SuiteAccountConformanceAdapter {
  return {
    origin: ORIGIN,
    async open(scenario: SuiteConformanceScenario) {
      let current = scenario.account;
      const navigations: string[] = [];
      const fetch = createApiFetch({
        baseUrl: 'https://api.example',
        environment: 'test',
        fetch: scenario.fetch,
        tokenProvider: () => Promise.resolve(current.token),
        sessionSubject: () => (bound ? current : scenario.account).subject,
      });
      const storages = new Map([[scenario.account.subject, memoryOAuthStorage()]]);
      if (scenario.inFlight !== null)
        await storages.get(scenario.account.subject)?.save(scenario.inFlight);
      const runtimeOf = ({ subject }: SuiteConformanceAccount): SuiteRuntime =>
        createSuiteRuntime({
          platform: 'web',
          origin: ORIGIN,
          transport: suiteFetchTransport({ fetch, basePath: 'https://api.example/v1' }),
          isCurrentIdentity: () => !bound || current.subject === subject,
          storage: storages.get(subject) ?? memoryOAuthStorage(),
          randomUUID: () => crypto.randomUUID(),
          navigate: (url) => void navigations.push(url),
        });
      let runtime = runtimeOf(current);
      const { pathname, search } = new URL(scenario.path, ORIGIN);
      const page = () => (
        <SuiteRuntimeProvider runtime={runtime}>
          {pathname === '/suite/authorize' ? (
            <Authorize query={search} name={current.displayName} />
          ) : (
            <Linked url={`${ORIGIN}${scenario.path}`} />
          )}
        </SuiteRuntimeProvider>
      );
      const { container, rerender, unmount } = render(page());
      return {
        signIn: (account) => {
          current = account;
          if (!bound) return;
          runtime = runtimeOf(account);
          rerender(page());
        },
        approve: () => {
          act(() => {
            container.querySelector('button')?.click();
          });
        },
        settle: settled,
        text: () => container.textContent,
        navigations: () => navigations,
        close: unmount,
      };
    },
  };
}

describe('the hooks with one runtime per account', () => {
  for (const { name, run } of createSuiteAccountConformanceTests(adapterOf({ bound: true })))
    it(name, run);
});

/** Shows a refusal to whoever is signed in when it arrives. */
function withLateErrors(adapter: SuiteAccountConformanceAdapter): SuiteAccountConformanceAdapter {
  return {
    origin: adapter.origin,
    async open(scenario) {
      let error = '';
      const page = await adapter.open({
        ...scenario,
        fetch: async (input, init) => {
          const response = await scenario.fetch(input, init);
          if (!response.ok) error = ' This did not work.';
          return response;
        },
      });
      return { ...page, text: () => page.text() + error };
    },
  };
}

it('fails a product that shows a late refusal to the next account', async () => {
  const failed: string[] = [];
  const adapter = withLateErrors(adapterOf({ bound: true }));
  for (const { name, run } of createSuiteAccountConformanceTests(adapter))
    await run().catch((error: unknown) => failed.push(`${name}: ${String(error)}`));
  expect(failed).toEqual([
    expect.stringMatching(/refused late: .*changed the page of another account/u),
  ]);
});

describe('a product that keeps one client and one session subject for every account', () => {
  it('fails each case with an account change on the authorize page', async () => {
    const failed: string[] = [];
    for (const { name, run } of createSuiteAccountConformanceTests(adapterOf({ bound: false })))
      await run().catch((error: unknown) => failed.push(`${name}: ${String(error)}`));
    expect(failed).toEqual([
      expect.stringMatching(/while the preview loads: .*sent without the token/u),
      expect.stringMatching(/open question away .*shows the name of the first account/u),
      expect.stringMatching(/while the approval runs: .*was redirected/u),
      expect.stringMatching(/refused late: .*does not name Conformance Ben/u),
    ]);
  });
});
