import {
  createApiFetch,
  type AccountBoundFetch,
  type FetchImplementation,
} from '@baukit/api-runtime';
import { describe, expect, expectTypeOf, it } from 'vitest';
import { SuiteClient, suiteFetchTransport } from './index.js';
import { settle } from './test-support/fixture.js';

type SuiteFetch = Parameters<typeof suiteFetchTransport>[0]['fetch'];

/** Account b signs in after the client checked its account and before the request has its token. */
async function approveDuringSwitch(
  createFetch: (
    options: Parameters<typeof createApiFetch>[0] & { readonly sessionSubject: () => string },
  ) => AccountBoundFetch,
) {
  let account = 'a';
  let giveToken = (): void => undefined;
  const tokens: (string | null)[] = [];
  const fetch = createFetch({
    baseUrl: 'https://beta.example',
    environment: 'test',
    fetch: (input, init) => {
      tokens.push(new Request(input, init).headers.get('authorization'));
      return Promise.resolve(Response.json({ redirectUrl: 'https://alpha.example/callback' }));
    },
    tokenProvider: async () => {
      await new Promise<void>((resolve) => {
        giveToken = resolve;
      });
      return `token-${account}`;
    },
    sessionSubject: () => account,
  });
  const client = new SuiteClient(
    suiteFetchTransport({ fetch, basePath: 'https://beta.example' }),
    () => account === 'a',
  );
  const approval = client
    .authorize({ client: 'alpha', state: 'state', codeChallenge: 'challenge' })
    .catch((error: unknown) => error);
  await settle();
  account = 'b';
  giveToken();
  return { outcome: await approval, tokens };
}

describe('a suite request whose token is read after the account changed', () => {
  it('is not sent by an api runtime with sessionSubject', async () => {
    const { outcome, tokens } = await approveDuringSwitch(createApiFetch);
    expect(tokens).toEqual([]);
    expect(outcome).toMatchObject({ code: 'unauthenticated' });
  });

  it('carries the token of the new account when a fetch only claims to be bound', async () => {
    const { outcome, tokens } = await approveDuringSwitch(({ sessionSubject: _, ...options }) =>
      Object.assign(createApiFetch(options), { accountBound: true as const }),
    );
    expect(tokens).toEqual(['Bearer token-b']);
    expect(outcome).toMatchObject({ code: 'unauthenticated' });
  });

  it('needs a fetch that is bound to the account, by type', () => {
    expectTypeOf<AccountBoundFetch>().toExtend<SuiteFetch>();
    expectTypeOf<FetchImplementation>().not.toExtend<SuiteFetch>();
  });
});
