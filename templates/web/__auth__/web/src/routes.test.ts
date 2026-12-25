import { expect, it } from 'vitest';

import { parseSignInReturn } from './routes';

it.each(['/', '/?page=delete-profile', '/?page=settings', '/?item=item-1'])(
  'opens the page %s after the sign-in',
  (route) => {
    expect(parseSignInReturn(route)).toBe(route);
  },
);

{% if context.backend %}it('opens the permissions page after the sign-in', () => {
  expect(parseSignInReturn('/settings/permissions')).toBe('/settings/permissions');
});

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
