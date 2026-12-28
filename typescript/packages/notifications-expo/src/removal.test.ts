import {
  encodeOwnedNotificationMarker,
  OWNED_NOTIFICATION_DATA_KEY,
  ownedNotificationIdentifier,
} from '@baukit/notifications-core';
import { describe, expect, it } from 'vitest';

import { removeExpoNotifications, type ExpoScheduledNotification } from './index.js';

function owned(namespace: string, logicalId: string): ExpoScheduledNotification {
  const marker = { namespace, logicalId, epochMilliseconds: 1, contentDigest: 'v1' };
  return {
    identifier: ownedNotificationIdentifier(namespace, logicalId),
    content: { data: { [OWNED_NOTIFICATION_DATA_KEY]: encodeOwnedNotificationMarker(marker) } },
  };
}

function tray(planned: ExpoScheduledNotification[], shown: ExpoScheduledNotification[]) {
  const state = { planned, shown };
  const refused = new Set<string>();
  const without = (list: ExpoScheduledNotification[], identifier: string) => {
    if (refused.has(identifier)) throw new Error('refused');
    return list.filter((entry) => entry.identifier !== identifier);
  };
  const api = {
    getAllScheduledNotificationsAsync: () => Promise.resolve(state.planned),
    getPresentedNotificationsAsync: () =>
      Promise.resolve(state.shown.map((request) => ({ request }))),
    cancelScheduledNotificationAsync: (identifier: string) =>
      new Promise<void>((resolve) => {
        state.planned = without(state.planned, identifier);
        resolve();
      }),
    dismissNotificationAsync: (identifier: string) =>
      new Promise<void>((resolve) => {
        state.shown = without(state.shown, identifier);
        resolve();
      }),
  };
  return { api, refused, state };
}

const A = owned('reminders', 'a');
const B = owned('reminders', 'b');
const OTHER = owned('downloads', 'a');
const PUSHED = { identifier: 'pushed', content: { data: { kind: 'reminder' } } };
const NO_DATA = { identifier: 'no-data', content: { data: null } };

describe('removeExpoNotifications', () => {
  it('cancels and dismisses the selected notifications and leaves the others', async () => {
    const { api, state } = tray([A, OTHER, NO_DATA], [B, PUSHED, NO_DATA]);
    await removeExpoNotifications(api, {
      namespaces: ['reminders'],
      matches: ({ content }) => content.data?.['kind'] === 'reminder',
    });
    expect(state).toEqual({ planned: [OTHER, NO_DATA], shown: [NO_DATA] });
  });

  it('removes nothing without a selection', async () => {
    const { api, state } = tray([A], [PUSHED]);
    await removeExpoNotifications(api, {});
    expect(state).toEqual({ planned: [A], shown: [PUSHED] });
  });

  it('removes the rest when the phone refuses one, and rejects', async () => {
    const { api, refused, state } = tray([A, B], [B]);
    refused.add(A.identifier);
    await expect(removeExpoNotifications(api, { namespaces: ['reminders'] })).rejects.toMatchObject(
      { cause: new Error('refused') },
    );
    expect(state).toEqual({ planned: [A], shown: [] });
  });

  it('dismisses the shown ones when the planned ones cannot be listed', async () => {
    const { api, state } = tray([A], [B]);
    const failure = new Error('list failed');
    const broken = { ...api, getAllScheduledNotificationsAsync: () => Promise.reject(failure) };
    await expect(
      removeExpoNotifications(broken, { namespaces: ['reminders'] }),
    ).rejects.toMatchObject({ cause: failure });
    expect(state.shown).toEqual([]);
  });
});
