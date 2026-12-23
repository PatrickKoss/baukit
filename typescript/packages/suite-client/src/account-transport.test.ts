import { createApiFetch } from '@baukit/api-runtime';
import { describe, expect, it } from 'vitest';
import { SuiteClient, suiteFetchTransport } from './index.js';
import { settle } from './test-support/fixture.js';

/** Account b signs in after the client checked its account and before the request has its token. */
async function approveDuringSwitch(options: { readonly bound: boolean }) {
  let account = 'a';
  let giveToken = (): void => undefined;
  const tokens: (string | null)[] = [];
  const fetch = createApiFetch({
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
    ...(options.bound ? { sessionSubject: () => account } : {}),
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
    const { outcome, tokens } = await approveDuringSwitch({ bound: true });
    expect(tokens).toEqual([]);
    expect(outcome).toMatchObject({ code: 'unauthenticated' });
  });

  it('carries the token of the new account without sessionSubject', async () => {
    const { outcome, tokens } = await approveDuringSwitch({ bound: false });
    expect(tokens).toEqual(['Bearer token-b']);
    expect(outcome).toMatchObject({ code: 'unauthenticated' });
  });
});
