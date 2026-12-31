import { describe, expect, expectTypeOf, it } from 'vitest';

import {
  createHeldRouteGuard,
  createRouteGuard,
  type HeldRouteOptions,
  type RouteStorage,
} from './index.js';

const PATTERNS = [
  '/',
  '/invite',
  '/invite/new',
  '/invite/[token]',
  '/reset/[code]',
  '/items/[id]',
  '/files',
  '/files/[...path]',
] as const;
const STORAGE = {
  '/invite/[token]': { memory: true, opensAt: '/invite' },
  '/reset/[code]': 'memory',
  '/items/[id]': 'stored',
  '/files/[...path]': { memory: true, opensAt: '/files' },
} as const satisfies RouteStorage<(typeof PATTERNS)[number]>;

const parse = createHeldRouteGuard(PATTERNS, {
  storage: STORAGE,
  keepQuery: { '/': ['page'], '/invite/[token]': ['team'], '/items/[id]': ['tab'] },
  secretQuery: { '/': ['code'], '/items/[id]': ['share'], '/reset/[code]': ['proof'] },
});

describe('createHeldRouteGuard', () => {
  it('splits a memory route into its address and its secret', () => {
    expect(parse('/invite/one%2Dtime?team=7&other=x#top')).toEqual({
      pattern: '/invite/[token]',
      route: '/invite/one%2Dtime?team=7',
      opensAt: '/invite?team=7',
      params: { token: 'one-time' },
    });
    expect(parse('/files/a/one-time')?.params).toEqual({ path: 'a/one-time' });
  });

  it('splits the secrets of a query from the other parameters', () => {
    expect(parse('/?code=a%20b&page=invite&state=x#code=y')).toEqual({
      pattern: '/',
      route: '/?page=invite&code=a%20b',
      opensAt: '/?page=invite',
      params: { code: 'a b' },
    });
    expect(parse('/items/42?share=s&tab=notes')).toMatchObject({
      opensAt: '/items/42?tab=notes',
      params: { id: '42', share: 's' },
    });
  });

  it.each(['/invite/one-time?team=7', '/?page=invite&code=x'])(
    'reads the held route %s again without a change',
    (link) => {
      const page = parse(link);
      expect(page?.route).toBe(link);
      expect(parse(page?.route)).toEqual(page);
    },
  );

  it.each([
    '/',
    '/?page=invite',
    '/invite',
    '/invite/new',
    '/items/42?tab=notes',
    '/reset/one-time',
    '/reset/one-time?proof=x',
    '/Invite/one-time',
    '/missing?code=x',
    '//evil.test/invite/x',
    'https://evil.test/invite/x',
    '/invite/..',
    undefined,
    { route: '/invite/x' },
  ])('holds nothing for %j', (value) => {
    expect(parse(value)).toBeNull();
  });

  it('holds the memory route when a catch-all matches first', () => {
    const guard = createHeldRouteGuard(['/invite', '/[...rest]', '/invite/[token]'], {
      storage: {
        '/[...rest]': 'stored',
        '/invite/[token]': { memory: true, opensAt: '/invite' },
      },
    });
    expect(guard('/invite/one-time')?.opensAt).toBe('/invite');
  });

  it('leaves a route with opensAt out of the stored routes', () => {
    const stored = createRouteGuard(PATTERNS, { storage: STORAGE });
    expect(stored('/invite/one-time')).toBeNull();
    expect(stored('/Invite/one-time')).toBeNull();
  });

  it('rejects a parameter that is kept and secret at the same time', () => {
    interface Query<Name extends string> {
      readonly '/': readonly Name[];
    }
    type Secrets<Name extends string, Kept extends string> = NonNullable<
      HeldRouteOptions<'/', Query<Kept>, Query<Name>>['secretQuery']
    >;
    expectTypeOf<Query<'code'>>().not.toExtend<Secrets<'code', 'page' | 'code'>>();
    expectTypeOf<Query<'token'>>().toExtend<Secrets<'token', 'page' | 'code'>>();
    createHeldRouteGuard(['/'], {
      storage: {},
      keepQuery: { '/': ['page'] },
      secretQuery: { '/': ['code'] },
    });
  });

  it('accepts only a listed route without a placeholder as the address', () => {
    type Decisions = RouteStorage<'/invite' | '/invite/[token]'>;
    interface To<Address> {
      readonly '/invite/[token]': { readonly memory: true; readonly opensAt: Address };
    }
    expectTypeOf<To<'/invite'>>().toExtend<Decisions>();
    expectTypeOf<To<'/missing'>>().not.toExtend<Decisions>();
    expectTypeOf<To<'/invite/[token]'>>().not.toExtend<Decisions>();
  });
});
