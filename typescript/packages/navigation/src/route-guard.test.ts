import { describe, expect, expectTypeOf, it } from 'vitest';

import { createRouteGuard, type RouteGuardOptions, type RouteStorage } from './index.js';

const parseRoute = createRouteGuard([
  '/',
  '/profile',
  '/items/[id]',
  '/items/[id]/notes',
  '/docs/[...path]',
]);

describe('createRouteGuard', () => {
  it.each([
    '/',
    '/?page=delete-profile',
    '/#items-title',
    '/profile',
    '/profile?next=https://example.test',
    '/items/42',
    '/items/a%20b?tab=notes#top',
    '/items/42/notes',
    '/docs/guide',
    '/docs/guide/start',
  ])('returns the listed route %s', (route) => {
    expect(parseRoute(route)).toBe(route);
  });

  it.each([
    'https://evil.test',
    'https://evil.test/profile',
    'HTTPS:/profile',
    '//evil.test',
    '//evil.test/profile',
    '///evil.test',
    '/\\evil.test',
    '\\\\evil.test',
    '\\/evil.test',
    '/profile\\..\\',
    '/\t/evil.test',
    '/\n/evil.test',
    ' /profile',
    '/profile\n',
    '%2F%2Fevil.test',
    '/%2Fevil.test',
    '/%2fevil.test',
    '/%5Cevil.test',
    '/items/%2F%2Fevil.test',
    '/items/%5cevil.test',
    '/items/%252Fevil.test',
    '/items/%2e%2e',
    '/items/%0a',
    '/items/%c0%af',
    '/items/%',
    '/%70rofile',
    '/docs/..//evil.test',
    '/docs/../profile',
    '/docs/./guide',
    'javascript:alert(1)',
    'JavaScript:alert(1)',
    'java\nscript:alert(1)',
    'javascript%3Aalert(1)',
    '/javascript:alert(1)',
    'data:text/html,x',
    'profile',
    './profile',
    '../profile',
    '?page=1',
    '',
  ])('returns nothing for hostile input %j', (value) => {
    expect(parseRoute(value)).toBeNull();
  });

  it.each(['/missing', '/profile/', '/profile/extra', '/items', '/items/', '/items/[id]', '/docs'])(
    'returns nothing for the unlisted path %s',
    (value) => {
      expect(parseRoute(value)).toBeNull();
    },
  );

  it.each([undefined, null, 1, {}, ['/profile']])('returns nothing for %j', (value) => {
    expect(parseRoute(value)).toBeNull();
  });

  it('types the result as the listed routes', () => {
    const parse = createRouteGuard(['/profile', '/items/[id]']);
    expectTypeOf(parse).returns.toEqualTypeOf<
      | '/profile'
      | `/profile?${string}`
      | `/profile#${string}`
      | `/items/${string}`
      | `/items/${string}?${string}`
      | `/items/${string}#${string}`
      | null
    >();
  });
});

describe('createRouteGuard with keepQuery', () => {
  const parse = createRouteGuard(['/', '/budgets', '/items/[id]', '/items/new', '/settings'], {
    keepQuery: {
      '/budgets': ['budgetId', 'client_id', 'filter[]'],
      '/items/[id]': ['tab'],
      '/items/new': ['template'],
    },
    storage: { '/items/[id]': 'stored' },
  });

  it.each([
    ['/budgets?budgetId=7', '/budgets?budgetId=7'],
    ['/budgets?code=one-time&budgetId=7&state=x', '/budgets?budgetId=7'],
    ['/budgets?budgetId=7&code=x&budgetId=8', '/budgets?budgetId=7&budgetId=8'],
    [
      '/budgets?budgetId=a%26code%3Db%2526%20+%C3%A4',
      '/budgets?budgetId=a%26code%3Db%2526%20+%C3%A4',
    ],
    ['/budgets?budgetId', '/budgets?budgetId'],
    ['/budgets?client%5Fid=app', '/budgets?client%5Fid=app'],
    ['/budgets?filter[]=open', '/budgets?filter%5B%5D=open'],
    ['/budgets?BudgetId=7&budgetIds=8', '/budgets'],
    ['/budgets?code=x#budgetId=7', '/budgets'],
    ['/budgets#top?budgetId=7', '/budgets'],
    ['/budgets?&&', '/budgets'],
    ['/settings?budgetId=7', '/settings'],
    ['/settings?code={raw}', '/settings'],
    ['/?budgetId=7#top', '/'],
    ['/items/42?tab=notes&template=x', '/items/42?tab=notes'],
    ['/items/new?tab=notes&template=x', '/items/new?template=x'],
  ])('turns %s into %s, also when it reads it again', (link, kept) => {
    expect(parse(link)).toBe(kept);
    expect(parse(kept)).toBe(kept);
  });

  it.each([
    '//evil.test?budgetId=7',
    '/missing?budgetId=7',
    '/items/..?tab=x',
    '/budgets?budgetId=ä',
  ])('returns nothing for %s', (link) => {
    expect(parse(link)).toBeNull();
  });

  it('keeps no query without names', () => {
    expect(createRouteGuard(['/budgets'], { keepQuery: {} })('/budgets?budgetId=7')).toBe(
      '/budgets',
    );
  });

  it('accepts names only for a listed route', () => {
    type NamedRoute = keyof NonNullable<RouteGuardOptions<'/budgets'>['keepQuery']>;
    expectTypeOf<NamedRoute>().toEqualTypeOf<'/budgets'>();
  });
});

describe('createRouteGuard with storage', () => {
  const patterns = ['/', '/invite/[token]', '/invite/new', '/items/[id]', '/[...rest]'] as const;
  const parse = createRouteGuard(patterns, {
    keepQuery: { '/items/[id]': ['tab'], '/invite/[token]': ['tab'], '/[...rest]': ['tab'] },
    storage: { '/invite/[token]': 'memory', '/items/[id]': 'stored', '/[...rest]': 'stored' },
  });

  it.each([
    '/invite/one-time',
    '/invite/one-time?tab=notes',
    '/invite/one-time#top',
    '/invite/one%2Dtime',
    '/invite/one-time/',
    '/invite//one-time',
    '/Invite/one-time',
    '/INVITE/one-time',
    '/%69nvite/one-time',
    '/%49nvite/one-time',
    '/Invite/new',
  ])('never returns the memory route %s', (link) => {
    expect(parse(link)).toBeNull();
  });

  it.each([
    ['/', '/'],
    ['/invite/new?token=x', '/invite/new'],
    ['/items/42?tab=notes&code=x#top', '/items/42?tab=notes'],
    ['/help/start', '/help/start'],
  ])('returns the stored route %s as %s', (link, stored) => {
    expect(parse(link)).toBe(stored);
  });

  it('keeps a catch-all with a secret in memory and lets the plain guard open it', () => {
    const files = ['/files/[...path]'] as const;
    const stored = createRouteGuard(files, { storage: { '/files/[...path]': 'memory' } });
    expect(stored('/files/a/one-time')).toBeNull();
    expect(createRouteGuard(files)('/files/a/one-time')).toBe('/files/a/one-time');
  });

  it('stores no pattern that the types did not know', () => {
    const untyped: readonly `/${string}`[] = ['/invite/[token]'];
    expect(createRouteGuard(untyped, { storage: {} })('/invite/one-time')).toBeNull();
  });

  it('requires a decision for exactly the patterns with a placeholder', () => {
    interface Decision {
      readonly '/invite/[token]': 'memory';
    }
    type Decisions = RouteStorage<'/' | '/invite/[token]'>;
    type MoreDecisions = RouteStorage<'/' | '/invite/[token]' | '/[...rest]'>;
    expectTypeOf<Decision>().toExtend<Decisions>();
    expectTypeOf<Decision>().not.toExtend<MoreDecisions>();
    expectTypeOf<Decision & { readonly '/': 'memory' }>().not.toExtend<Decisions>();
    expectTypeOf<{ keepQuery: object }>().not.toExtend<RouteGuardOptions<'/invite/[token]'>>();
    expectTypeOf<{ keepQuery: object }>().toExtend<RouteGuardOptions<'/invite/new'>>();
  });
});
