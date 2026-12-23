import { readFileSync } from 'node:fs';
import { isRecord, parseJson } from '@baukit/type-guards';
import { describe, expect, it, vi } from 'vitest';
import { SuiteAuthorizeFlow } from './authorize-flow.js';
import { SuiteAuthorizeMachine, SuiteClient, SuiteFlowError } from './index.js';
import {
  FakeSuiteServer,
  preview,
  runtimeFixture,
  sentRequest,
  settle,
} from './test-support/fixture.js';

const INPUT = { client: 'alpha', state: 'state', codeChallenge: 'challenge', hint: 'hint-a' };
interface ProtocolVectors {
  readonly payloads: readonly { readonly name: string; readonly request?: unknown }[];
}
const protocol = parseJson(
  readFileSync(
    new URL('../../../../fixtures/suite-events/v1/link-protocol.json', import.meta.url),
    'utf8',
  ),
  (value): value is ProtocolVectors => isRecord(value) && Array.isArray(value['payloads']),
);
const PREVIEW = 'a GET /suite/authorizations/preview';
const APPROVAL = 'a POST /suite/authorizations';
const ENDED = { type: 'ended' };

/** The page of account `a`. Its transport takes the token of whoever is signed in when it sends. */
function pageOfA() {
  const server = new FakeSuiteServer();
  const session: { subject: string | null } = { subject: 'a' };
  const sent: string[] = [];
  const bodies: unknown[] = [];
  const transport = {
    accountBound: true as const,
    request: (method: string, path: string, body?: unknown) => {
      sent.push(sentRequest(session.subject, method, path));
      bodies.push(body);
      return server.request(method, path);
    },
  };
  const isCurrentIdentity = vi.fn((): boolean | Promise<boolean> => session.subject === 'a');
  const client = new SuiteClient(transport, isCurrentIdentity);
  const machine = new SuiteAuthorizeMachine(client, INPUT, {
    web: true,
    framed: false,
    signedIn: true,
  });
  return { server, session, sent, bodies, transport, isCurrentIdentity, client, machine };
}

describe('SuiteAuthorizeMachine when another account signs in', () => {
  it('approves nothing after the preview loaded', async () => {
    const { server, session, sent, machine } = pageOfA();
    server.preview = { ...preview, autoApprove: true };
    server.holdNext = 1;
    const loading = machine.load();
    await settle();
    session.subject = 'b';
    server.held[0]?.release();
    const state = await loading;
    expect(sent).toEqual([PREVIEW]);
    expect(state).toEqual(ENDED);
  });

  it.each(['approve', 'deny'] as const)('sends no %s for the open question', async (answer) => {
    const { session, sent, machine } = pageOfA();
    expect((await machine.load()).type).toBe('consent');
    session.subject = 'b';
    const state = await machine[answer]();
    expect(sent).toEqual([PREVIEW]);
    expect(state).toEqual(ENDED);
    session.subject = 'a';
    expect(await machine[answer]()).toEqual(ENDED);
    expect(sent).toEqual([PREVIEW]);
  });

  it.each(['approve', 'deny'] as const)('drops the late answer to %s', async (answer) => {
    const { server, session, machine } = pageOfA();
    await machine.load();
    server.holdNext = 1;
    const pending = machine[answer]();
    await settle();
    session.subject = 'b';
    server.held[0]?.release();
    expect(await pending).toEqual(ENDED);
  });

  it.each([
    ['approve', 'POST /suite/authorizations'],
    ['deny', 'POST /suite/authorizations/deny'],
  ] as const)('reports no error when a late answer refuses %s', async (answer, request) => {
    const { server, session, machine } = pageOfA();
    await machine.load();
    server.failNext(request, 'suite_peer_unknown');
    server.holdNext = 1;
    const pending = machine[answer]();
    await settle();
    session.subject = 'b';
    server.held[0]?.release();
    expect(await pending).toEqual(ENDED);
  });

  it('does not hand out the finished approval again', async () => {
    const { session, machine } = pageOfA();
    await machine.load();
    expect((await machine.approve()).type).toBe('redirect');
    session.subject = 'b';
    expect(await machine.approve()).toEqual(ENDED);
  });

  it('sends nothing while it cannot tell who is signed in', async () => {
    const { sent, isCurrentIdentity, machine } = pageOfA();
    await machine.load();
    isCurrentIdentity.mockImplementation(() => Promise.reject(new SuiteFlowError('locked')));
    expect(await machine.approve()).toEqual({ type: 'failed', code: 'locked' });
    isCurrentIdentity.mockImplementation(() => true);
    expect((await machine.approve()).type).toBe('redirect');
    expect(sent).toEqual([PREVIEW, APPROVAL]);
  });

  it('keeps the answer that the profile was erased', async () => {
    const { server, session, machine } = pageOfA();
    server.failNext('GET /suite/authorizations/preview', 'profile_erased');
    server.onRequest = () => {
      session.subject = null;
    };
    expect(await machine.load()).toEqual({ type: 'failed', code: 'profile_erased' });
  });
});

describe('SuiteAuthorizeMachine.end', () => {
  it('stops the automatic approval while the preview loads', async () => {
    const { server, sent, machine } = pageOfA();
    server.preview = { ...preview, autoApprove: true };
    server.holdNext = 1;
    const loading = machine.load();
    await settle();
    machine.end();
    server.held[0]?.release();
    expect(await loading).toEqual(ENDED);
    expect(sent).toEqual([PREVIEW]);
  });

  it.each(['profile_erased', 'rate_limited', null])('drops the late answer %s', async (code) => {
    const { server, machine } = pageOfA();
    await machine.load();
    if (code !== null) server.failNext('POST /suite/authorizations', code);
    server.holdNext = 1;
    const approval = machine.approve();
    await settle();
    machine.end();
    server.held[0]?.release();
    expect(await approval).toEqual(ENDED);
  });

  it('sends nothing afterwards', async () => {
    const { sent, machine } = pageOfA();
    machine.end();
    for (const answer of ['load', 'approve', 'deny'] as const)
      expect(await machine[answer]()).toEqual(ENDED);
    expect(sent).toEqual([]);
  });
});

describe('the approval that the server sees', () => {
  it.each([
    [true, { ...INPUT, automatic: true }],
    [false, INPUT],
  ])('says whether the user was asked, automatic %s', async (autoApprove, body) => {
    const { server, bodies, machine } = pageOfA();
    server.preview = { ...preview, autoApprove };
    await machine.load();
    await machine.approve();
    expect(bodies).toEqual([undefined, body]);
  });

  it.each(['authorize', 'authorize-automatic'])('has the body of the %s vector', async (name) => {
    const expected = protocol?.payloads.find((vector) => vector.name === name)?.request;
    const { server, bodies, client } = pageOfA();
    server.preview = { ...preview, autoApprove: name === 'authorize-automatic' };
    const machine = new SuiteAuthorizeMachine(
      client,
      {
        client: 'alpha',
        state: 'ICEiIyQlJicoKSorLC0uLzAxMjM0NTY3ODk6Ozw9Pj8',
        codeChallenge: 'E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM',
        hint: 'kPetKgWl81rXeCG76KqGdoiCdsjA1KPz5PpHIZRznp4',
      },
      { web: true, framed: false, signedIn: true },
    );
    await machine.load();
    await machine.approve();
    expect(bodies.at(-1)).toEqual(expected);
  });

  it('is a click after the server refused the automatic one', async () => {
    const { server, bodies, machine } = pageOfA();
    server.preview = { ...preview, autoApprove: true };
    server.failNext('POST /suite/authorizations', 'suite_link_account_mismatch');
    expect(await machine.load()).toMatchObject({ code: 'suite_link_account_mismatch' });
    await machine.approve();
    expect(bodies.at(-1)).toEqual(INPUT);
  });
});

describe('SuiteAuthorizeFlow when the account changes', () => {
  function flowOfA(displayName = () => Promise.resolve<string | null>('Ada')) {
    const page = pageOfA();
    const navigate = vi.fn<(url: string) => void>();
    const flow = new SuiteAuthorizeFlow({
      runtime: runtimeFixture(page.server, {
        transport: page.transport,
        isCurrentIdentity: page.isCurrentIdentity,
        navigate,
        loginClaims: { claim: () => true, clear: () => undefined },
      }),
      input: INPUT,
      framed: false,
      signedIn: true,
      auth: { signIn: () => Promise.resolve(), signOut: () => Promise.resolve(), displayName },
    });
    return { ...page, navigate, flow };
  }

  it('approves nothing after it stopped, and asks again after a new start', async () => {
    const { server, sent, navigate, flow } = flowOfA();
    server.preview = { ...preview, autoApprove: true };
    server.holdNext = 1;
    flow.start();
    await settle();
    flow.stop();
    server.held[0]?.release();
    await settle();
    expect(sent).toEqual([PREVIEW]);

    server.preview = preview;
    flow.start();
    await settle();
    expect(flow.getSnapshot()).toMatchObject({ state: { type: 'consent' }, displayName: 'Ada' });
    expect(sent).toEqual([PREVIEW, PREVIEW]);
    expect(navigate).not.toHaveBeenCalled();
  });

  it.each(['approve', 'deny'] as const)('takes the name away with a refused %s', async (answer) => {
    const { session, sent, navigate, flow } = flowOfA();
    flow.start();
    await settle();
    session.subject = 'b';
    await flow[answer]();
    expect(sent).toEqual([PREVIEW]);
    expect(navigate).not.toHaveBeenCalled();
    expect(flow.getSnapshot()).toEqual({
      state: ENDED,
      preview: null,
      displayName: null,
      switching: false,
    });
  });

  it('does not follow the approval again for the new account', async () => {
    const { session, navigate, flow } = flowOfA();
    flow.start();
    await settle();
    await flow.approve();
    session.subject = 'b';
    await flow.approve();
    expect(navigate).toHaveBeenCalledTimes(1);
    expect(flow.getSnapshot().state).toEqual(ENDED);
  });

  it('shows no name that arrives after the switch', async () => {
    let answer = (_name: string): void => undefined;
    const { session, flow } = flowOfA(
      () =>
        new Promise((resolve) => {
          answer = resolve;
        }),
    );
    flow.start();
    await settle();
    session.subject = 'b';
    answer('Ben');
    await settle();
    expect(flow.getSnapshot()).toMatchObject({ state: ENDED, preview: null, displayName: null });
  });
});
