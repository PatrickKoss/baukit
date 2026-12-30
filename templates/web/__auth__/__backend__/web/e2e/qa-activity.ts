import type { QaApiStub, QaProtectedRoute, QaRoute } from './qa.config';

const HOUR_MS = 3_600_000;
const hoursAgo = (hours: number): string => new Date(Date.now() - hours * HOUR_MS).toISOString();

export const ACTIVITY_URL = '**/me/activity?*';
const ARCHIVE_REQUESTS_URL = '**/me/activity/archive-requests';

type StubEntry = Readonly<Record<string, unknown>>;

/** An entry of the feed. The number gives it its id and its age in hours. */
export function stubEntry(number: number, entry: StubEntry = {}): StubEntry {
  return {
    id: `7a1f0c52-3c64-4b6b-9d0e-${String(number).padStart(12, '0')}`,
    occurredAt: hoursAgo(number),
    action: 'item.updated',
    outcome: 'succeeded',
    actor: { kind: 'self' },
    via: { kind: 'session' },
    count: 1,
    ...entry,
  };
}

/** The feed of an account whose only item has this name. It has asked for no archived entries. */
export function activityStubs(item: string): readonly QaApiStub[] {
  const agent = { kind: 'oauth_client', id: '7a1f0c52-3c64-4b6b-9d0e-2f8f5f3b1a01' };
  const items = [
    stubEntry(1, { target: { kind: 'item', label: item } }),
    stubEntry(2, { action: 'item.deleted', via: agent, count: 3 }),
    stubEntry(30, { action: 'data.opened', actor: { kind: 'support' }, via: undefined }),
    stubEntry(31, { action: 'reports.renamed' }),
  ];
  return [
    { url: ACTIVITY_URL, status: 200, body: { items, nextCursor: 'older' } },
    { url: ARCHIVE_REQUESTS_URL, status: 200, body: { items: [] } },
  ];
}

export const ACTIVITY_API_STUBS = activityStubs('Owner item');

export const ACTIVITY_ROUTE: QaRoute = {
  name: 'activity',
  path: '/settings/activity',
  heading: 'Activity',
  focusRingControl: 'More entries',
  screenSelector: '.shell',
  checkGeometry: false,
  authenticated: true,
  silentCalls: [
    {
      path: '/me/consents',
      reason: 'The page shows no analytics choice. The settings page reports this failure.',
    },
  ],
};

export const PROTECTED_ACTIVITY: QaProtectedRoute = {
  name: 'activity',
  path: '/settings/activity',
  api: ACTIVITY_URL,
  expiredMessage: 'Sign in to see what happened in your account.',
  privateText: 'Owner item',
  authenticated: true,
};
