import { describe, expect, expectTypeOf, it } from 'vitest';

import { createApiFetch, createApiRuntime } from './index.js';
import type { AccountBoundFetch, FetchImplementation } from './index.js';

const options = { baseUrl: 'https://api.example.test', environment: 'test' };
const sessionSubject = () => 'account-a';

describe('the fetch of a runtime', () => {
  it('says that it is bound to an account only with sessionSubject', () => {
    const bound = [
      createApiFetch({ ...options, sessionSubject }),
      createApiRuntime({ ...options, sessionSubject }).fetch,
    ];
    const unbound = [createApiFetch(options), createApiRuntime(options).fetch];
    expectTypeOf(bound).toEqualTypeOf<AccountBoundFetch[]>();
    expectTypeOf(unbound).toEqualTypeOf<FetchImplementation[]>();
    for (const fetch of bound) expect(fetch).toHaveProperty('accountBound', true);
    for (const fetch of unbound) expect(fetch).not.toHaveProperty('accountBound');
  });
});
