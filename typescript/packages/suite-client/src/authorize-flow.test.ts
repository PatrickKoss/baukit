import { describe, expect, it, vi } from 'vitest';
import { SuiteAuthorizeFlow, type SuiteAuthorizeAuth } from './authorize-flow.js';
import { createSuiteLoginClaims } from './index.js';
import { AUTHORIZE_PATH, FakeSuiteServer, runtimeFixture, settle } from './test-support/fixture.js';

function fixture(auth: Partial<SuiteAuthorizeAuth> = {}) {
  const server = new FakeSuiteServer();
  const navigate = vi.fn<(url: string) => void>();
  const signIn = vi.fn((_returnPath: string) => Promise.resolve());
  const entries = new Map<string, string>();
  const loginClaims = createSuiteLoginClaims({
    getItem: (key) => entries.get(key) ?? null,
    setItem: (key, value) => void entries.set(key, value),
    removeItem: (key) => void entries.delete(key),
  });
  const runtime = runtimeFixture(server, { navigate, loginClaims });
  const flowOf = (signedIn: boolean) =>
    new SuiteAuthorizeFlow({
      runtime,
      input: { client: 'alpha', state: 'state', codeChallenge: 'challenge' },
      framed: false,
      signedIn,
      auth: {
        signIn,
        signOut: () => Promise.resolve(),
        displayName: () => Promise.resolve(null),
        ...auth,
      },
    });
  return { server, navigate, signIn, flowOf };
}

describe('SuiteAuthorizeFlow', () => {
  it('does not leave the page when the user left it before the approval answered', async () => {
    const { server, navigate, flowOf } = fixture();
    const flow = flowOf(true);
    const stop = flow.start();
    await settle();
    server.holdNext = 1;
    const approval = flow.approve();
    await settle();
    stop();
    server.held[0]?.release();
    await approval;
    expect(server.requests).toContain('POST /suite/authorizations');
    expect(navigate).not.toHaveBeenCalled();
  });

  it('follows the approval again for a user who came back, and never on a denial', async () => {
    const { server, navigate, flowOf } = fixture();
    const flow = flowOf(true);
    flow.start();
    await settle();
    await flow.approve();
    await flow.deny();
    expect(navigate).toHaveBeenCalledTimes(1);
    await flow.approve();
    const approved = 'https://beta.example/approved';
    expect(navigate.mock.calls).toEqual([[approved], [approved]]);
    expect(server.requests.filter((request) => request.startsWith('POST'))).toHaveLength(1);
  });

  it('switches the account with one sign-in when the sign-out remounts the page', async () => {
    let finishSignOut = (): void => undefined;
    const { signIn, flowOf } = fixture({
      signOut: () =>
        new Promise<void>((resolve) => {
          finishSignOut = resolve;
        }),
    });
    const first = flowOf(true);
    const stop = first.start();
    await settle();
    const switched = first.switchAccount();
    stop();
    flowOf(false).start();
    await settle();
    expect(signIn).not.toHaveBeenCalled();
    finishSignOut();
    await switched;
    expect(signIn.mock.calls).toEqual([[AUTHORIZE_PATH]]);
  });
});
