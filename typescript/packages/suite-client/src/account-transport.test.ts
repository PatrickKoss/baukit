import {
  createApiFetch,
  type AccountBoundApiRuntimeOptions,
  type AccountBoundFetch,
  type FetchImplementation,
} from '@baukit/api-runtime';
import { retryableOnce } from '@baukit/async';
import { describe, expect, expectTypeOf, it } from 'vitest';
import {
  SuiteClient,
  SuiteFlowError,
  suiteFetchTransport,
  type SuiteIdentityCheck,
  type SuiteTransport,
} from './index.js';
import { settle } from './test-support/fixture.js';

type SuiteFetch = Parameters<typeof suiteFetchTransport>[0]['fetch'];

/** Account b signs in after the client checked its account and before the request has its token. */
async function approveDuringSwitch(
  createFetch: (
    options: Pick<
      AccountBoundApiRuntimeOptions,
      'baseUrl' | 'environment' | 'fetch' | 'tokenProvider' | 'sessionSubject'
    >,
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

/** Account b signs in while the module with the transport loads. */
async function approveDuringLoad(
  lazyTransport: (
    load: () => Promise<SuiteTransport>,
    isCurrentIdentity: SuiteIdentityCheck,
  ) => SuiteTransport,
) {
  let account = 'a';
  let finishLoad = (): void => undefined;
  const loaded = new Promise<void>((resolve) => {
    finishLoad = resolve;
  });
  const tokens: (string | null)[] = [];
  const fetch = createApiFetch({
    baseUrl: 'https://beta.example',
    environment: 'test',
    fetch: (input, init) => {
      tokens.push(new Request(input, init).headers.get('authorization'));
      return Promise.resolve(Response.json({ redirectUrl: 'https://alpha.example/callback' }));
    },
    tokenProvider: () => Promise.resolve(`token-${account}`),
    sessionSubject: () => account,
  });
  const load = async () => {
    await loaded;
    return suiteFetchTransport({ fetch, basePath: 'https://beta.example' });
  };
  const isCurrentIdentity = () => account === 'a';
  const client = new SuiteClient(lazyTransport(load, isCurrentIdentity), isCurrentIdentity);
  const approval = client
    .authorize({ client: 'alpha', state: 'state', codeChallenge: 'challenge' })
    .catch((error: unknown) => error);
  await settle();
  account = 'b';
  finishLoad();
  return { outcome: await approval, tokens };
}

describe('a transport that loads with its first request', () => {
  it('sends nothing when the account changed during the load and it asks again', async () => {
    const { outcome, tokens } = await approveDuringLoad((loadTransport, isCurrentIdentity) => {
      const load = retryableOnce(loadTransport);
      return {
        accountBound: true,
        async request(method, path, body) {
          const transport = await load();
          if (!(await isCurrentIdentity())) throw new SuiteFlowError('unauthenticated');
          return transport.request(method, path, body);
        },
      };
    });
    expect(tokens).toEqual([]);
    expect(outcome).toMatchObject({ code: 'unauthenticated' });
  });

  it('sends the request of the old account with the new token when it does not ask', async () => {
    const { tokens } = await approveDuringLoad((load) => ({
      accountBound: true,
      request: async (method, path, body) => (await load()).request(method, path, body),
    }));
    expect(tokens).toEqual(['Bearer token-b']);
  });
});
