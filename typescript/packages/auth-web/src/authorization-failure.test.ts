import { expect, it } from 'vitest';

import { OidcClient, OidcError } from './index.js';
import { discoveryResponse, fakeBrowser, required } from './test-support/browser-session.js';

const CONFIG = {
  issuer: 'https://identity.example.test/realm',
  clientId: 'product-web',
  redirectUri: 'https://app.example.test/',
  storageKeyPrefix: 'oidc',
};

async function refusal(answer: Record<string, string>): Promise<unknown> {
  const tab = fakeBrowser(() => Promise.resolve(discoveryResponse())).tab();
  const client = new OidcClient(CONFIG, tab.environment);
  await client.login();
  const state = required(new URL(required(tab.navigations.at(-1))).searchParams.get('state'));
  const query = new URLSearchParams({ ...answer, state });
  tab.setCurrentUrl(`${CONFIG.redirectUri}?${query.toString()}`);
  try {
    client.completeCallback();
  } catch (cause) {
    return cause;
  }
  return undefined;
}

it.each([
  {
    error: 'temporarily_unavailable',
    error_description: 'authentication_expired',
    reason: 'already_signed_in',
  },
  { error: 'temporarily_unavailable', error_description: 'maintenance', reason: 'other' },
  { error: 'temporarily_unavailable', reason: 'other' },
  { error: 'access_denied', error_description: 'authentication_expired', reason: 'access_denied' },
  { error: 'access_denied', reason: 'access_denied' },
  { error: 'server_error', error_description: 'authentication_expired', reason: 'other' },
  { error: '"<script>', reason: 'other' },
])('reports $error with $error_description as $reason', async ({ reason, ...answer }) => {
  const cause = await refusal(answer);

  expect(cause).toBeInstanceOf(OidcError);
  expect(cause).toMatchObject({ code: 'authorization_failed', reason });
});
