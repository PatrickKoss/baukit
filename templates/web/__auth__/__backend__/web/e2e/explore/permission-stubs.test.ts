import { expect, it } from 'vitest';

import { EXPLORE_STUBS, findStub } from './stubs.ts';

const ORIGIN = 'http://127.0.0.1:4173';

it.each([
  '/permissions',
  '/agent-grants',
  '/agent-grants/grant-1',
  '/agent-grants/grant-1/reconnect',
  '/api-tokens',
  '/api-tokens/token-1',
  '/pending-actions',
  '/pending-actions/action-1/approve',
  '/pending-actions/action-1/reject',
])('answers %s, which the page of the assistants and API tokens calls', (path) => {
  expect(findStub(ORIGIN + path, EXPLORE_STUBS)).toBeDefined();
});
