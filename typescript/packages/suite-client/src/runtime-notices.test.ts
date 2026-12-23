import { expect, it, vi } from 'vitest';
import { SuiteLinkedMachine, type SuiteRuntime } from './index.js';
import { FakeSuiteServer, ORIGIN, runtimeFixture, settle } from './test-support/fixture.js';

const COMPLETE = 'POST /suite/links/requests/request/complete';

/** Opens the callback page and answers with the token for the screen of connected apps. */
async function openCallback(runtime: SuiteRuntime, state: string): Promise<string | undefined> {
  const machine = new SuiteLinkedMachine({
    platform: 'web',
    originalUrl: `${ORIGIN}/suite/linked?state=${state}&request=request&code=code`,
    session: runtime.session,
    navigation: runtime.navigation,
    scrubHistory: () => undefined,
    refresh: runtime.store.load,
  });
  const linked = await machine.restore(false, true);
  return linked.type === 'connected_apps' ? linked.noticeToken : undefined;
}

async function startedConnection() {
  const server = new FakeSuiteServer();
  const runtime = runtimeFixture(server);
  void runtime.store.connect('beta');
  await settle();
  return { server, runtime };
}

it('keeps the last notice of a connection until it is cleared', async () => {
  const { runtime } = await startedConnection();
  const suiteResult = await openCallback(runtime, 'uuid-1');
  const changed = vi.fn();
  runtime.notices.subscribe(changed);

  expect(runtime.notices.receive({ suiteResult, suiteError: undefined })).toBe(true);
  expect(changed).toHaveBeenCalledTimes(1);
  expect(runtime.notices.getSnapshot()).toEqual({ connected: true, errorCode: null });
  runtime.notices.clear();
  expect(runtime.notices.getSnapshot()).toBeNull();
});

it.each([
  ['suite_code_invalid', 'another-state', undefined],
  ['suite_link_account_mismatch', 'uuid-1', 'suite_link_account_mismatch'],
])('keeps the notice %s of a connection that failed', async (errorCode, state, refusal) => {
  const { server, runtime } = await startedConnection();
  if (refusal !== undefined) server.failNext(COMPLETE, refusal);
  const suiteError = await openCallback(runtime, state);

  expect(runtime.notices.receive({ suiteResult: undefined, suiteError })).toBe(false);
  expect(runtime.notices.getSnapshot()).toMatchObject({ connected: false, errorCode });
});

it('shows no notice of the account before', async () => {
  const { runtime } = await startedConnection();
  const suiteResult = await openCallback(runtime, 'uuid-1');
  const next = runtimeFixture(new FakeSuiteServer());

  next.notices.receive({ suiteResult, suiteError: undefined });
  expect(next.notices.getSnapshot()).toBeNull();
});
