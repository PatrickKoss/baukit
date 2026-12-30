import { expect, it } from 'vitest';

import { parseSignInReturn } from './routes';

it.each(['/', '/?page=delete-profile', '/?page=settings', '/?item=item-1'])(
  'opens the page %s after the sign-in',
  (route) => {
    expect(parseSignInReturn(route)).toBe(route);
  },
);

{% if context.backend %}it.each(['/settings/activity', '/settings/permissions'])(
  'opens the page %s of the account after the sign-in',
  (route) => {
    expect(parseSignInReturn(route)).toBe(route);
  },
);

{% endif %}it.each([
  'https://evil.example',
  '//evil.example',
  '/\\evil.example',
  '/%2Fevil.example',
  'javascript:alert(1)',
  '/missing',
  null,
])('opens nothing for %s', (value) => {
  expect(parseSignInReturn(value)).toBeNull();
});
