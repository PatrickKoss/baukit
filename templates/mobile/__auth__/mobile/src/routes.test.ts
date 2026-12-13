import { parseAppRoute } from './routes';

it.each(['/', '/workspace/items', '/settings', '/workspace/privacy?from=reminder'])(
  'opens the screen %s',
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
  undefined,
])('opens nothing for %s', (value) => {
  expect(parseAppRoute(value)).toBeNull();
});
