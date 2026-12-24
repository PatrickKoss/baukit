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

const untyped: {
  createApiClient(options: object): unknown;
  createApiFetch(options: object): unknown;
  createApiRuntime(options: object): unknown;
} = { createApiClient, createApiFetch, createApiRuntime };

describe('a hook that names an account', () => {
  const hook = () => undefined;

  it.each([
    ['onProfileErased', { onProfileErased: hook }],
    ['onOtherProfileErased', { onOtherProfileErased: hook }],
    ['onUnauthorizedExhausted', { onUnauthorizedExhausted: hook }],
  ] as const)('needs sessionSubject for %s', (name, hooks) => {
    const unbound = { ...options, ...hooks };
    const message = `${name} requires sessionSubject`;
    expect(() => untyped.createApiFetch(unbound)).toThrow(message);
    expect(() => untyped.createApiRuntime(unbound)).toThrow(message);
    expect(() => untyped.createApiClient(unbound)).toThrow(message);

    expect(() => createApiClient({ ...unbound, sessionSubject })).not.toThrow();
  });

  it('cannot lose its sessionSubject on the way through ApiRuntimeOptions', () => {
    const maybeBound: { sessionSubject?: () => string | undefined } = {};
    const erased = { ...options, onProfileErased: hook };
    const other = { ...options, onOtherProfileErased: hook };
    const exhausted = { ...options, onUnauthorizedExhausted: hook };
    const sometimes = { ...options, ...maybeBound, onProfileErased: hook };
    const passedOn = { ...options, sessionSubject, onProfileErased: hook };

    expectTypeOf(erased).not.toExtend<ApiRuntimeOptions>();
    expectTypeOf(other).not.toExtend<ApiRuntimeOptions>();
    expectTypeOf(exhausted).not.toExtend<ApiRuntimeOptions>();
    expectTypeOf(sometimes).not.toExtend<ApiRuntimeOptions>();
    expectTypeOf(passedOn).toExtend<ApiRuntimeOptions>();
    for (const broken of [erased, other, exhausted, sometimes]) {
      expect(() => untyped.createApiFetch(broken)).toThrow('requires sessionSubject');
    }
    expect(createApiFetch(passedOn)).toHaveProperty('accountBound', true);
  });
});
