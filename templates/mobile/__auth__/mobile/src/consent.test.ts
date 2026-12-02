import { createApiRuntime, MockFetch } from '@baukit/api-runtime';
import { describe, expect, it } from '@jest/globals';

import { consentState, decideConsent } from './consent';

function runtimeWith(mock: MockFetch) {
  return createApiRuntime({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    fetch: mock.fetch,
    requestIdFactory: () => '00000000-0000-4000-8000-000000000001',
  });
}

const granted = {
  purpose: 'analytics',
  decision: 'granted',
  policyVersion: '1',
  source: 'user',
  recordedAt: '2026-12-01T10:00:00Z',
};

describe('consentState', () => {
  it('reads the policy and current decisions', async () => {
    const state = {
      policyVersion: '1',
      purposes: ['analytics', 'necessary'],
      exempt: ['necessary'],
      consents: [granted],
    };
    const mock = new MockFetch().enqueueJson(state);

    await expect(consentState(runtimeWith(mock).fetch)).resolves.toEqual(state);
    mock.assertRequest(0, { method: 'GET', url: 'https://api.example.test/me/consents' });
  });

  it.each([
    ['a list', []],
    ['a missing exempt list', { policyVersion: '1', purposes: [], consents: [] }],
    [
      'an unknown decision',
      {
        policyVersion: '1',
        purposes: [],
        exempt: [],
        consents: [{ ...granted, decision: 'maybe' }],
      },
    ],
  ])('rejects %s', async (_label, body) => {
    const mock = new MockFetch().enqueueJson(body);

    await expect(consentState(runtimeWith(mock).fetch)).rejects.toThrow(
      'The API returned an invalid consent response.',
    );
  });
});

describe('decideConsent', () => {
  it('sends the decision with the policy version the user saw', async () => {
    const mock = new MockFetch().enqueueJson([granted]);

    await expect(
      decideConsent(runtimeWith(mock).fetch, 'analytics', 'granted', '1'),
    ).resolves.toEqual([granted]);
    mock.assertRequest(0, {
      method: 'PUT',
      url: 'https://api.example.test/me/consents/analytics',
    });
    await expect(mock.request(0).json()).resolves.toEqual({
      decision: 'granted',
      policyVersion: '1',
    });
  });

  it('rejects a response that is not a record list', async () => {
    const mock = new MockFetch().enqueueJson({ consents: [] });

    await expect(
      decideConsent(runtimeWith(mock).fetch, 'analytics', 'withdrawn', '1'),
    ).rejects.toThrow('The API returned an invalid consent response.');
  });
});
