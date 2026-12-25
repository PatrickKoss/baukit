// @vitest-environment jsdom

import { act, cleanup, renderHook, type RenderHookResult } from '@testing-library/react';
import { ApiError, ApiUnavailableError, type ApiRequestInit } from '@baukit/api-runtime';
import { isRecord, isString, parseJson } from '@baukit/type-guards';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import { apiFetch } from './api';
import { accountConsent, useConsent, type Consent } from './consent';

vi.mock('./api', () => ({ apiFetch: vi.fn() }));

const ALICE = '5b0c1c1e-0000-4000-8000-00000000000a';
const BOB = '5b0c1c1e-0000-4000-8000-00000000000b';

interface Decision {
  readonly decision: string;
  readonly policyVersion: string;
}

function isDecision(value: unknown): value is Decision {
  return isRecord(value) && isString(value['decision']) && isString(value['policyVersion']);
}

function sentDecision(init: RequestInit | undefined): Decision | undefined {
  return parseJson(typeof init?.body === 'string' ? init.body : null, isDecision);
}

const mockFetch = vi.mocked(apiFetch);
const mockServer = {
  offline: false,
  /** Network failures hold the API, so only a press sends a request. */
  held: false,
  policyVersion: '1',
  consents: [] as readonly object[],
};
interface Account {
  readonly id: string | undefined;
}
type Hook = RenderHookResult<Consent, Account>;

function resetServer(): void {
  Object.assign(mockServer, { offline: false, held: false, policyVersion: '1', consents: [] });
}

function respond(init?: ApiRequestInit): Promise<Response> {
  if (mockServer.held && init?.passNetworkHold !== true) {
    return Promise.reject(new ApiUnavailableError('request', 0));
  }
  if (mockServer.offline) return Promise.reject(new Error('offline'));
  if (init?.method === 'PUT') {
    const sent = sentDecision(init);
    if (sent === undefined) throw new Error('PUT without a consent decision');
    const { decision, policyVersion } = sent;
    if (policyVersion !== mockServer.policyVersion) {
      const error = {
        code: 'consent_policy_version_stale',
        message: '',
        requestId: 'r',
        details: {},
      };
      return Promise.reject(new ApiError({ error }, 409));
    }
    serverRecord(decision);
    return Promise.resolve(Response.json(mockServer.consents));
  }
  const { policyVersion, consents } = mockServer;
  return Promise.resolve(
    Response.json({ policyVersion, purposes: ['analytics'], exempt: [], consents }),
  );
}

function serverRecord(decision: string, source = 'user'): void {
  const { policyVersion } = mockServer;
  mockServer.consents = [{ purpose: 'analytics', decision, policyVersion, source }];
}

function sentDecisions(): readonly Decision[] {
  return mockFetch.mock.calls.flatMap(([, init]) => {
    const sent = init?.method === 'PUT' ? sentDecision(init) : undefined;
    return sent === undefined ? [] : [sent];
  });
}

/** The fake API answers in microtasks, so one timer turn is enough. */
function settled(): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve);
  });
}

async function renderConsent(id: string | undefined): Promise<Hook> {
  const hook = renderHook((account: Account) => useConsent(account.id !== undefined, account.id), {
    initialProps: { id },
  });
  await act(settled);
  return hook;
}

async function choose(result: Hook['result'], choice: 'granted' | 'denied'): Promise<void> {
  await act(async () => {
    result.current.choose(choice);
    await settled();
  });
}

async function signInAs(rerender: Hook['rerender'], id: string): Promise<void> {
  rerender({ id });
  await act(settled);
}

async function becomeVisible(): Promise<void> {
  await act(async () => {
    document.dispatchEvent(new Event('visibilitychange'));
    await settled();
  });
}

afterEach(cleanup);

beforeEach(async () => {
  resetServer();
  localStorage.clear();
  accountConsent.forget(ALICE);
  mockFetch.mockReset().mockImplementation((_input, init) => respond(init));
  await accountConsent.follow({ status: 'account', id: BOB });
  await accountConsent.follow({ status: 'visitor' });
  resetServer();
  mockFetch.mockClear();
});

it('keeps the choice of a visitor on this device', async () => {
  const { result } = await renderConsent(undefined);
  await choose(result, 'granted');
  expect(mockFetch).not.toHaveBeenCalled();
  expect(result.current.consent).toBe('granted');
});

it('stores a grant of the account and starts analytics after it', async () => {
  const { result } = await renderConsent(ALICE);
  await choose(result, 'granted');
  expect(sentDecisions()).toEqual([{ decision: 'granted', policyVersion: '1' }]);
  expect(result.current.consent).toBe('granted');
});

it('applies a choice from another device when the app is visible again', async () => {
  serverRecord('granted');
  const { result } = await renderConsent(ALICE);
  expect(result.current.consent).toBe('granted');
  serverRecord('withdrawn');
  await becomeVisible();
  expect(result.current.consent).toBe('denied');
});

it('asks past the network hold for a press, not when the app is visible again', async () => {
  mockServer.held = true;
  serverRecord('granted');
  const { result } = await renderConsent(ALICE);
  await act(async () => {
    document.dispatchEvent(new Event('visibilitychange'));
    await settled();
  });
  expect(result.current).toMatchObject({ consent: 'unknown', notice: 'not_saved' });

  await act(async () => {
    result.current.refresh?.();
    await settled();
  });
  expect(result.current).toMatchObject({ consent: 'granted', notice: undefined });
});

it('asks again instead of sending a grant made before sign-in', async () => {
  const { result, rerender } = await renderConsent(undefined);
  await choose(result, 'granted');
  await signInAs(rerender, ALICE);
  expect(sentDecisions()).toEqual([]);
  expect(result.current.consent).toBe('unknown');
});

it('stores a refusal made before sign-in over a grant on the server', async () => {
  serverRecord('granted');
  const { result, rerender } = await renderConsent(undefined);
  await choose(result, 'denied');
  await signInAs(rerender, ALICE);
  expect(sentDecisions()).toEqual([{ decision: 'withdrawn', policyVersion: '1' }]);
  expect(result.current.consent).toBe('denied');
});

it('shows a withdrawal by Global Privacy Control and sends nothing', async () => {
  serverRecord('withdrawn', 'global_privacy_control');
  const { result } = await renderConsent(ALICE);
  expect(result.current).toMatchObject({ consent: 'denied', notice: 'global_privacy_control' });
  expect(sentDecisions()).toEqual([]);
});

it('asks again after the policy changed and does not retry the old answer', async () => {
  const { result } = await renderConsent(ALICE);
  mockServer.policyVersion = '2';
  await choose(result, 'granted');
  expect(sentDecisions()).toEqual([{ decision: 'granted', policyVersion: '1' }]);
  expect(result.current).toMatchObject({ consent: 'unknown', notice: 'policy_changed' });
});

it('keeps analytics off when a grant fails and withdraws without a connection', async () => {
  const { result } = await renderConsent(ALICE);
  mockServer.offline = true;
  await choose(result, 'granted');
  expect(result.current).toMatchObject({ consent: 'unknown', notice: 'not_saved' });
  await choose(result, 'denied');
  expect(result.current).toMatchObject({ consent: 'denied', notice: 'not_saved' });
});

it('does not send the choice of one account for the next', async () => {
  const { result, rerender } = await renderConsent(ALICE);
  mockServer.offline = true;
  await choose(result, 'denied');
  mockServer.offline = false;
  mockFetch.mockClear();
  await signInAs(rerender, BOB);
  expect(sentDecisions()).toEqual([]);
  expect(result.current.consent).toBe('unknown');
});
