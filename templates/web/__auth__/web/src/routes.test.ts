import { expect, it } from 'vitest';

import { parseAppRoute } from './routes';

it.each(['/', '/?page=delete-profile', '/?page=settings', '/#items-title'])(
  'opens the page %s',
  (route) => {
    expect(parseAppRoute(route)).toBe(route);
  },
);

it.each([
  'https://evil.example',
  '//evil.example',
  '/\\evil.example',
  '/%2Fevil.example',
  'javascript:alert(1)',
  '/missing',
  null,
])('opens nothing for %s', (value) => {
  expect(parseAppRoute(value)).toBeNull();
});
