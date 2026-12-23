import { expect, it } from 'vitest';

import { DELETE_PROFILE_HREF } from './account-deletion-link';

it('points at the delete profile page', () => {
  expect(DELETE_PROFILE_HREF).toBe('/?page=delete-profile');
});
