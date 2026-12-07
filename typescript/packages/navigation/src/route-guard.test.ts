import { describe, expect, expectTypeOf, it } from 'vitest';

import { createRouteGuard } from './index.js';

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
