import type { ReactElement } from 'react';

import { ActivityPage } from '../activity/activity-page';
import type { AccountPageSession } from './account-page';
import { PermissionsPage } from './permissions-page';

/** The page of the signed-in account at this path, if there is one. */
export function accountPage(path: string, session: AccountPageSession): ReactElement | undefined {
  switch (path) {
    case '/settings/activity':
      return <ActivityPage session={session} />;
    case '/settings/permissions':
      return <PermissionsPage session={session} />;
    default:
      return undefined;
  }
}
