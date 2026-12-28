import type { QaApiStub, QaProtectedRoute, QaRoute } from './qa.config';
import {
  ACTIVITY_API_STUBS,
  ACTIVITY_ROUTE,
  activityStubs,
  PROTECTED_ACTIVITY,
} from './qa-activity.ts';
import {
  assistantStubs,
  PERMISSION_API_STUBS,
  PERMISSION_ROUTE,
  PROTECTED_PERMISSIONS,
} from './qa-permissions.ts';

/** The pages below the settings that show data of the signed-in account. */
export const ACCOUNT_ROUTES: readonly QaRoute[] = [ACTIVITY_ROUTE, PERMISSION_ROUTE];

export const PROTECTED_ACCOUNT_ROUTES: readonly QaProtectedRoute[] = [
  PROTECTED_ACTIVITY,
  PROTECTED_PERMISSIONS,
];

export const ACCOUNT_API_STUBS: readonly QaApiStub[] = [
  ...PERMISSION_API_STUBS,
  ...ACTIVITY_API_STUBS,
];

/** The pages of an account whose only assistant and only item have this name. */
export function accountStubs(name: string): readonly QaApiStub[] {
  return [...assistantStubs(name), ...activityStubs(name)];
}
