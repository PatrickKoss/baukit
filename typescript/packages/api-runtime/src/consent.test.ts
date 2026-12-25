import { beforeEach, describe, expect, it, vi } from 'vitest';

import { AccountConsent, consentSubject, type AnalyticsConsent } from './consent.js';
import { ApiError, ApiUnavailableError, NetworkError, type ApiRequestInit } from './index.js';

const ALICE = consentSubject(true, 'alice');
const BOB = consentSubject(true, 'bob');
const VISITOR = consentSubject(false, undefined);
const CONFIRMING = consentSubject(true, undefined);

interface StoredDecision {
  readonly decision: string;
  readonly policyVersion: string;
  readonly source: string;
}

interface Sent {
  readonly account: string;
  readonly decision: string;
  readonly policyVersion: string;
}

/** The consent routes of `baukit-data-subject`, for the account whose token is current. */
class FakeConsentApi {
  account = 'alice';
  policyVersion = '1';
  globalPrivacyControl = false;
  offline = false;
  /** Rejects like a runtime whose origin network failures hold. */
  held = false;
  beforeStore: (() => void) | undefined;
  readonly sent: Sent[] = [];
  readonly records = new Map<string, StoredDecision>();

  readonly fetch = async (_input: unknown, init?: ApiRequestInit): Promise<Response> => {
    await Promise.resolve();
    this.#reach(init);
    if (this.globalPrivacyControl && this.records.get(this.account)?.decision !== 'withdrawn') {
      this.record('withdrawn', 'global_privacy_control');
    }
    if (init?.method !== 'PUT') {
      return Response.json({
        policyVersion: this.policyVersion,
        purposes: ['analytics'],
        exempt: [],
        consents: this.#consents(),
      });
    }
    this.beforeStore?.();
    const body = (await new Response(init.body).json()) as Omit<Sent, 'account'>;
    this.sent.push({ account: this.account, ...body });
    if (body.policyVersion !== this.policyVersion) throw refusal('consent_policy_version_stale');
    if (this.globalPrivacyControl && body.decision === 'granted') {
      throw refusal('consent_global_privacy_control_conflict');
    }
    this.record(body.decision);
    return Response.json(this.#consents());
  };

  record(decision: string, source = 'user', policyVersion = this.policyVersion): void {
    this.records.set(this.account, { decision, policyVersion, source });
  }

  #reach(init: ApiRequestInit | undefined): void {
    if (this.held && init?.passNetworkHold !== true) throw new ApiUnavailableError('request', 0);
    if (this.offline || init?.signal?.aborted === true) {
      throw new NetworkError('offline', 'request', undefined);
    }
  }

  #consents(): readonly object[] {
    const record = this.records.get(this.account);
    return record === undefined ? [] : [{ purpose: 'analytics', ...record }];
  }
}

function refusal(code: string): ApiError {
  return new ApiError({ error: { code, message: code, requestId: 'r', details: {} } }, 409);
}

class FakeAnalytics {
  consent: AnalyticsConsent = 'unknown';
  readonly history: AnalyticsConsent[] = [];
  readonly identify = vi.fn();
  readonly reset = vi.fn();

  setConsent(consent: AnalyticsConsent): void {
    this.consent = consent;
    this.history.push(consent);
  }
}

let api: FakeConsentApi;
let analytics: FakeAnalytics;
let stored: Map<string, string>;

/** A new instance over the same storage is an app restart. */
function start(): AccountConsent {
  return new AccountConsent({
    analytics,
    fetch: api.fetch,
    storage: {
      getItem: (key) => stored.get(key) ?? null,
      setItem: (key, value) => void stored.set(key, value),
    },
    storageKey: 'consent',
  });
}

beforeEach(() => {
  api = new FakeConsentApi();
  analytics = new FakeAnalytics();
  stored = new Map();
});

describe('a choice made after sign-in', () => {
  it('stores a grant before analytics starts', async () => {
    const consent = start();
    await consent.follow(ALICE);
    api.beforeStore = () => {
      expect(analytics.consent).toBe('unknown');
    };
    await consent.choose('granted');

    expect(api.sent).toEqual([{ account: 'alice', decision: 'granted', policyVersion: '1' }]);
    expect(consent.getSnapshot()).toEqual({
      consent: 'granted',
      notice: undefined,
      loading: false,
    });
    expect(analytics.identify).toHaveBeenCalledExactlyOnceWith('alice');
  });

  it('waits for the first load when the user chooses at once', async () => {
    const consent = start();
    void consent.follow(ALICE);
    await consent.choose('granted');

    expect(analytics.consent).toBe('granted');
  });

  it('applies a choice from another device on sign-in and on refresh', async () => {
    api.record('granted');
    const consent = start();
    await consent.follow(ALICE);
    expect(analytics.consent).toBe('granted');

    api.record('withdrawn');
    await consent.refresh();
    expect(analytics.consent).toBe('denied');
    expect(api.sent).toEqual([]);
  });

  it('lets a withdrawal win over a grant that is still being saved', async () => {
    const consent = start();
    await consent.follow(ALICE);
    const granting = consent.choose('granted');
    api.beforeStore = () => {
      api.beforeStore = undefined;
      void consent.choose('denied');
    };
    await granting;
    await consent.refresh();

    expect(analytics.history).not.toContain('granted');
    expect(api.records.get('alice')?.decision).toBe('withdrawn');
    expect(consent.getSnapshot()).toEqual({ consent: 'denied', notice: undefined, loading: false });
  });
});

describe('a choice made before sign-in', () => {
  it('asks again instead of sending a grant', async () => {
    const consent = start();
    await consent.choose('granted');
    expect(analytics.consent).toBe('granted');
    await consent.follow(ALICE);

    expect(api.sent).toEqual([]);
    expect(analytics.consent).toBe('unknown');
  });

  it.each([undefined, 'granted'])('stores a refusal when the server has %s', async (decision) => {
    if (decision !== undefined) api.record(decision);
    const consent = start();
    await consent.choose('denied');
    await consent.follow(CONFIRMING);
    await consent.follow(ALICE);

    expect(api.sent).toEqual([{ account: 'alice', decision: 'withdrawn', policyVersion: '1' }]);
    expect(analytics.history).not.toContain('granted');
    expect(analytics.consent).toBe('denied');
  });

  it('keeps a withdrawal from the server over a local grant', async () => {
    api.record('withdrawn');
    const consent = start();
    await consent.choose('granted');
    await consent.follow(ALICE);

    expect(analytics.consent).toBe('denied');
    expect(api.sent).toEqual([]);
  });
});

describe('Global Privacy Control', () => {
  it('shows the withdrawal and does not send the old grant again', async () => {
    api.record('granted');
    const consent = start();
    await consent.follow(ALICE);
    api.globalPrivacyControl = true;
    await consent.refresh();
    await start().follow(ALICE);

    expect(consent.getSnapshot()).toEqual({
      consent: 'denied',
      notice: 'global_privacy_control',
      loading: false,
    });
    expect(api.sent).toEqual([]);
  });

  it('shows why a grant was refused', async () => {
    api.globalPrivacyControl = true;
    const consent = start();
    await consent.follow(ALICE);
    await consent.choose('granted');

    expect(consent.getSnapshot()).toEqual({
      consent: 'denied',
      notice: 'global_privacy_control',
      loading: false,
    });
    expect(analytics.history).not.toContain('granted');
  });
});

describe('a changed policy', () => {
  it.each([
    ['granted', 'unknown'],
    ['denied', 'denied'],
  ] as const)('asks again after a stale %s without retrying it', async (choice, expected) => {
    const consent = start();
    await consent.follow(ALICE);
    api.policyVersion = '2';
    if (choice === 'denied') api.record('granted');
    await consent.choose(choice);

    expect(consent.getSnapshot()).toEqual({
      consent: expected,
      notice: 'policy_changed',
      loading: false,
    });
    expect(api.sent.filter((sent) => sent.policyVersion === '2')).toEqual([]);

    await consent.choose(choice);
    expect(api.sent.at(-1)).toMatchObject({ policyVersion: '2' });
    expect(consent.getSnapshot().notice).toBeUndefined();
  });

  it('asks once when the API refuses the version it just returned', async () => {
    const consent = start();
    await consent.follow(ALICE);
    api.beforeStore = () => {
      throw refusal('consent_policy_version_stale');
    };
    await consent.choose('denied');

    expect(consent.getSnapshot()).toEqual({
      consent: 'denied',
      notice: 'policy_changed',
      loading: false,
    });
  });

  it('does not run analytics on a grant for an older policy', async () => {
    api.record('granted', 'user', '0');
    const consent = start();
    await consent.follow(ALICE);

    expect(consent.getSnapshot()).toEqual({
      consent: 'unknown',
      notice: 'policy_changed',
      loading: false,
    });
  });
});

describe('the first read of an account', () => {
  it('is loading until the API answered, and not again on a refresh', async () => {
    const consent = start();
    expect(consent.getSnapshot().loading).toBe(false);
    await consent.follow(CONFIRMING);
    expect(consent.getSnapshot().loading).toBe(true);
    const reading = consent.follow(ALICE);
    expect(consent.getSnapshot().loading).toBe(true);
    await reading;
    expect(consent.getSnapshot().loading).toBe(false);

    const refreshing = consent.refresh();
    expect(consent.getSnapshot().loading).toBe(false);
    await refreshing;
  });

  it('ends with a notice when the API cannot be reached', async () => {
    api.offline = true;
    const consent = start();
    await consent.follow(ALICE);
    expect(consent.getSnapshot()).toEqual({
      consent: 'unknown',
      notice: 'not_saved',
      loading: false,
    });
  });

  it('ends at once when the user refuses, and at sign-out', async () => {
    const consent = start();
    await consent.follow(CONFIRMING);
    await consent.choose('denied');
    expect(consent.getSnapshot()).toMatchObject({ consent: 'denied', loading: false });

    const other = start();
    void other.follow(BOB);
    await other.follow(VISITOR);
    expect(other.getSnapshot().loading).toBe(false);
  });
});

describe('a failed request', () => {
  it('does not start analytics on a grant the server did not confirm', async () => {
    const consent = start();
    await consent.follow(ALICE);
    api.offline = true;
    await consent.choose('granted');

    expect(consent.getSnapshot()).toEqual({
      consent: 'unknown',
      notice: 'not_saved',
      loading: false,
    });
    expect(analytics.history).not.toContain('granted');
  });

  it('withdraws locally at once and sends it after a restart', async () => {
    api.record('granted');
    const consent = start();
    await consent.follow(ALICE);
    api.offline = true;
    const withdrawing = consent.choose('denied');
    expect(analytics.consent).toBe('denied');
    await withdrawing;
    expect(consent.getSnapshot().notice).toBe('not_saved');

    api.offline = false;
    analytics = new FakeAnalytics();
    await start().follow(ALICE);
    expect(api.records.get('alice')?.decision).toBe('withdrawn');
    expect(analytics.history).not.toContain('granted');
  });

  it('keeps a withdrawal in memory when storage fails', async () => {
    api.record('granted');
    const consent = new AccountConsent({
      analytics,
      fetch: api.fetch,
      storage: {
        getItem: () => {
          throw new Error('blocked');
        },
        setItem: () => {
          throw new Error('blocked');
        },
      },
      storageKey: 'consent',
    });
    await consent.follow(ALICE);
    api.offline = true;
    await consent.choose('denied');
    api.offline = false;
    await consent.refresh();

    expect(api.records.get('alice')?.decision).toBe('withdrawn');
  });
});

describe('another account on the same device', () => {
  it.each(['granted', 'denied'] as const)('does not get a %s choice', async (choice) => {
    const consent = start();
    await consent.follow(ALICE);
    await consent.choose(choice);
    api.sent.length = 0;
    await consent.follow(VISITOR);
    expect(analytics.consent).toBe('unknown');

    api.account = 'bob';
    await consent.follow(BOB);
    expect(api.sent).toEqual([]);
    expect(analytics.consent).toBe('unknown');
  });

  it('keeps an unsent withdrawal for the account that made it', async () => {
    api.record('granted');
    const consent = start();
    await consent.follow(ALICE);
    api.offline = true;
    await consent.choose('denied');
    api.offline = false;
    api.account = 'bob';
    await consent.follow(BOB);
    expect(api.sent).toEqual([]);

    api.account = 'alice';
    await consent.follow(ALICE);
    expect(api.sent).toEqual([{ account: 'alice', decision: 'withdrawn', policyVersion: '1' }]);
  });

  it('drops the choice of a switched account that is still waiting', async () => {
    const consent = start();
    void consent.follow(ALICE);
    void consent.choose('granted');
    api.account = 'bob';
    await consent.follow(BOB);

    expect(api.sent).toEqual([]);
    expect(analytics.consent).toBe('unknown');
  });

  it('clears a grant on sign-out after another tab released the account', async () => {
    const consent = start();
    await consent.follow(ALICE);
    await consent.choose('granted');
    stored.clear();
    await consent.follow(VISITOR);

    expect(analytics.consent).toBe('unknown');
  });

  it('forgets an erased account', async () => {
    const consent = start();
    await consent.follow(ALICE);
    api.offline = true;
    await consent.choose('denied');
    await consent.follow(VISITOR);
    consent.forget('alice');

    expect([...stored.values()].join()).not.toContain('alice');
  });
});

describe('a session whose account is not confirmed yet', () => {
  it('refuses a grant and carries a refusal over', async () => {
    const consent = start();
    await consent.follow(CONFIRMING);
    await consent.choose('granted');
    expect(consent.getSnapshot()).toEqual({
      consent: 'unknown',
      notice: 'not_saved',
      loading: false,
    });

    await consent.choose('denied');
    await start().follow(ALICE);
    expect(api.records.get('alice')?.decision).toBe('withdrawn');
  });
});

describe('a reload that looks signed out until the session has loaded', () => {
  it('keeps a refusal that no account has taken', async () => {
    api.record('granted');
    const beforeReload = start();
    await beforeReload.follow(CONFIRMING);
    await beforeReload.choose('denied');

    const consent = start();
    await consent.follow(VISITOR);
    expect(analytics.consent).toBe('denied');
    await consent.follow(CONFIRMING);
    await consent.follow(ALICE);

    expect(analytics.history).not.toContain('granted');
    expect(api.records.get('alice')?.decision).toBe('withdrawn');
  });

  it('keeps the refusal when the analytics client does not store consent', async () => {
    api.record('granted');
    const beforeReload = start();
    await beforeReload.choose('denied');
    analytics = new FakeAnalytics();

    const consent = start();
    await consent.follow(VISITOR);
    expect(analytics.consent).toBe('denied');
    await consent.follow(ALICE);
    expect(analytics.history).not.toContain('granted');
  });

  it('does not run analytics on the stored grant of an account', async () => {
    const beforeReload = start();
    await beforeReload.follow(ALICE);
    await beforeReload.choose('granted');

    const consent = start();
    expect(analytics.consent).toBe('unknown');
    await consent.follow(VISITOR);
    expect(analytics.reset).toHaveBeenCalledOnce();
  });

  it('neither sends a grant made meanwhile nor identifies the account', async () => {
    const consent = start();
    await consent.follow(VISITOR);
    await consent.choose('granted');
    await consent.follow(CONFIRMING);
    expect(analytics.consent).toBe('unknown');
    await consent.follow(ALICE);

    expect(api.sent).toEqual([]);
    expect(analytics.identify).not.toHaveBeenCalled();
    expect(analytics.consent).toBe('unknown');
  });
});

describe('while network failures hold the API', () => {
  it('reads the choice for a press, not for a return to the app', async () => {
    api.record('granted');
    api.held = true;
    const consent = start();
    await consent.follow(ALICE);
    await consent.refresh();
    expect(consent.getSnapshot().notice).toBe('not_saved');

    await consent.refresh({ passNetworkHold: true });

    expect(consent.getSnapshot()).toEqual({
      consent: 'granted',
      notice: undefined,
      loading: false,
    });
  });

  it.each([
    ['granted', 'granted'],
    ['denied', 'withdrawn'],
  ] as const)('stores the choice %s', async (choice, decision) => {
    api.held = true;
    const consent = start();
    await consent.follow(ALICE);
    await consent.refresh({ passNetworkHold: true });

    await consent.choose(choice);

    expect(api.sent).toEqual([{ account: 'alice', decision, policyVersion: '1' }]);
    expect(consent.getSnapshot()).toMatchObject({ consent: choice, notice: undefined });
  });
});

it('rejects an invalid response and notifies subscribers', async () => {
  const listener = vi.fn();
  const consent = new AccountConsent({
    analytics,
    fetch: () => Promise.resolve(Response.json({ policyVersion: '1', consents: [{}] })),
    storage: { getItem: () => null, setItem: () => undefined },
    storageKey: 'consent',
  });
  const unsubscribe = consent.subscribe(listener);
  await consent.follow(ALICE);
  expect(consent.getSnapshot().notice).toBe('not_saved');
  expect(listener).toHaveBeenCalled();

  unsubscribe();
  listener.mockClear();
  await consent.choose('denied');
  expect(listener).not.toHaveBeenCalled();
});
