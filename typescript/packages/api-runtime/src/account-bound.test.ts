import { describe, expect, expectTypeOf, it } from 'vitest';

import { createApiClient, createApiFetch, createApiRuntime } from './index.js';
import type { AccountBoundFetch, ApiRuntimeOptions, FetchImplementation } from './index.js';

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

describe('a hook that names an account', () => {
  const hook = () => undefined;

  it.each([
    ['onProfileErased', { onProfileErased: hook }],
    ['onOtherProfileErased', { onOtherProfileErased: hook }],
    ['onUnauthorizedExhausted', { onUnauthorizedExhausted: hook }],
  ] as const)('needs sessionSubject for %s', (name, hooks) => {
    const unbound = { ...options, ...hooks };
    const message = `${name} requires sessionSubject`;
    // @ts-expect-error -- the hook could end the session of another account
    expect(() => createApiFetch(unbound)).toThrow(message);
    // @ts-expect-error -- the hook could end the session of another account
    expect(() => createApiRuntime(unbound)).toThrow(message);
    // @ts-expect-error -- the hook could end the session of another account
    expect(() => createApiClient(unbound)).toThrow(message);

    expect(() => createApiClient({ ...unbound, sessionSubject })).not.toThrow();
  });

  it('cannot lose its sessionSubject on the way through ApiRuntimeOptions', () => {
    // @ts-expect-error -- the hook could end the session of another account
    const erased: ApiRuntimeOptions = { ...options, onProfileErased: hook };
    // @ts-expect-error -- without a subject no profile can be told from the current one
    const other: ApiRuntimeOptions = { ...options, onOtherProfileErased: hook };
    // @ts-expect-error -- the hook could end the session of another account
    const exhausted: ApiRuntimeOptions = { ...options, onUnauthorizedExhausted: hook };
    const maybeBound: { sessionSubject?: () => string | undefined } = {};
    // @ts-expect-error -- the subject can be missing
    const sometimes: ApiRuntimeOptions = { ...options, ...maybeBound, onProfileErased: hook };
    const passedOn: ApiRuntimeOptions = { ...options, sessionSubject, onProfileErased: hook };

    for (const broken of [erased, other, exhausted, sometimes]) {
      expect(() => createApiFetch(broken)).toThrow('requires sessionSubject');
    }
    expect(createApiFetch(passedOn)).toHaveProperty('accountBound', true);
  });
});
