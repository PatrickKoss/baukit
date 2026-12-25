import { describe, expect, it } from 'vitest';
import {
  clampSuiteReplayDate,
  defaultSuiteReplayDate,
  isSuiteReplayDate,
  SuiteClient,
  suiteFetchTransport,
  suiteIntentRoute,
  suiteLinkedUrl,
} from './index.js';

describe('suiteFetchTransport', () => {
  function transportOf(response: () => Response) {
    const calls: { input: string; init: RequestInit }[] = [];
    const transport = suiteFetchTransport({
      basePath: '/api/v1',
      fetch: Object.assign(
        (input: string, init: RequestInit) => {
          calls.push({ input, init });
          return Promise.resolve(response());
        },
        { accountBound: true as const },
      ),
    });
    return { calls, client: new SuiteClient(transport, () => true) };
  }

  it('sends JSON below the base path', async () => {
    const { calls, client } = transportOf(() => new Response(null, { status: 202 }));
    await client.replay('link', '2026-01-01');
    await client.disconnect('link');
    expect(calls).toEqual([
      {
        input: '/api/v1/suite/links/link/replay',
        init: {
          method: 'POST',
          headers: { Accept: 'application/json', 'Content-Type': 'application/json' },
          body: '{"since":"2026-01-01"}',
        },
      },
      {
        input: '/api/v1/suite/links/link',
        init: { method: 'DELETE', headers: { Accept: 'application/json' } },
      },
    ]);
  });

  it('returns the decoded body', async () => {
    const { client } = transportOf(() => Response.json([]));
    await expect(client.peers()).resolves.toEqual([]);
  });

  it('fails with the code and details of the error envelope', async () => {
    const error = { code: 'rate_limited', message: 'slow down', details: { retryAfter: 3 } };
    const { client } = transportOf(() => Response.json({ error }, { status: 429 }));
    await expect(client.disconnect('link')).rejects.toMatchObject({
      code: 'rate_limited',
      details: { retryAfter: 3 },
    });
  });

  it.each([
    () => new Response('<html>', { status: 502 }),
    () => Response.json({}, { status: 500 }),
  ])('fails with suite_unavailable without an envelope', async (response) => {
    const { client } = transportOf(response);
    await expect(client.disconnect('link')).rejects.toMatchObject({ code: 'suite_unavailable' });
  });
});

describe('suiteIntentRoute', () => {
  it.each([
    ['alpha://suite/linked?code=1&state=2', '/suite/linked?code=1&state=2'],
    ['alpha:///suite/linked', '/suite/linked'],
    ['/suite/authorize?client=beta#top', '/suite/authorize?client=beta'],
    ['alpha://suite/linked/other', null],
    ['beta://suite/linked', null],
    ['alpha://invite/1', null],
  ])('maps %s to %s', (intent, route) => {
    expect(suiteIntentRoute('alpha', intent)).toBe(route);
  });
});

describe('suiteLinkedUrl', () => {
  it('rebuilds the callback of each platform and keeps repeated parameters', () => {
    const params = { state: 'a b', code: ['1', '2'], missing: undefined };
    expect(suiteLinkedUrl({ platform: 'native', origin: 'alpha://suite' }, params)).toBe(
      'alpha://suite/linked?state=a+b&code=1&code=2',
    );
    expect(suiteLinkedUrl({ platform: 'web', origin: 'https://alpha.example' }, params)).toBe(
      'https://alpha.example/suite/linked?state=a+b&code=1&code=2',
    );
  });
});

describe('replay dates', () => {
  const today = '2026-03-31';

  it('starts 90 days back, or on the earliest day', () => {
    expect(defaultSuiteReplayDate('2025-01-01', today)).toBe('2025-12-31');
    expect(defaultSuiteReplayDate('2026-03-01', today)).toBe('2026-03-01');
  });

  it('accepts and clamps to the days of the window', () => {
    expect(clampSuiteReplayDate('2026-02-28', '2026-03-01', today)).toBe('2026-03-01');
    expect(clampSuiteReplayDate('2026-04-01', '2026-03-01', today)).toBe(today);
    expect(clampSuiteReplayDate('2026-03-15', '2026-03-01', today)).toBe('2026-03-15');
    expect(isSuiteReplayDate('2026-03-01', '2026-03-01', today)).toBe(true);
    expect(isSuiteReplayDate(today, '2026-03-01', today)).toBe(true);
    expect(isSuiteReplayDate('2026-04-01', '2026-03-01', today)).toBe(false);
    expect(isSuiteReplayDate('2026-02-30', '2026-01-01', today)).toBe(false);
  });
});
