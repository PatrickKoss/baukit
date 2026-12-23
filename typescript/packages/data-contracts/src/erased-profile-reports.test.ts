import { expect, it, vi } from 'vitest';

import { ErasedProfileReports } from './index.js';

const A = { profileId: 'profile-a' };
const B = { profileId: 'profile-b' };

it('keeps what nobody listened to for the next listener, and tells it once', () => {
  const reports = new ErasedProfileReports();
  const first = vi.fn();
  const second = vi.fn();
  const third = vi.fn();

  reports.report(A);
  const stop = reports.subscribe(first);
  stop();
  reports.report(B);
  reports.subscribe(second);
  reports.subscribe(third);

  expect(first.mock.calls).toEqual([[A]]);
  expect(second.mock.calls).toEqual([[B]]);
  expect(third).not.toHaveBeenCalled();
});
