import { isOwnedBy } from '@baukit/notifications-core';
import type * as ExpoNotifications from 'expo-notifications';

import { pendingNotification, type ExpoScheduledNotification } from './scheduled-notification.js';

/** The calls `removeExpoNotifications` makes on the `expo-notifications` module. */
export interface ExpoNotificationRemovalApi extends Pick<
  typeof ExpoNotifications,
  'cancelScheduledNotificationAsync' | 'dismissNotificationAsync'
> {
  getAllScheduledNotificationsAsync(): Promise<readonly ExpoScheduledNotification[]>;
  getPresentedNotificationsAsync(): Promise<
    readonly { readonly request: ExpoScheduledNotification }[]
  >;
}

export interface ExpoNotificationSelection {
  /** Selects what the owned scheduler planned for these namespaces. */
  readonly namespaces?: readonly string[];
  /** Selects more notifications, such as pushed ones or ones planned without the owned scheduler. */
  readonly matches?: (notification: ExpoScheduledNotification) => boolean;
}

/**
 * Cancels the selected planned notifications and dismisses the selected shown ones. Tries all of them,
 * then rejects when a call failed. The message names no notification.
 */
export async function removeExpoNotifications(
  api: ExpoNotificationRemovalApi,
  { namespaces = [], matches = () => false }: ExpoNotificationSelection,
): Promise<void> {
  const failures: unknown[] = [];

  async function removeSelected(
    list: () => Promise<readonly ExpoScheduledNotification[]>,
    remove: (identifier: string) => Promise<void>,
  ): Promise<void> {
    try {
      const selected = (await list()).filter(
        (notification) => isOwned(notification, namespaces) || matches(notification),
      );
      const results = await Promise.allSettled(
        selected.map(async ({ identifier }) => remove(identifier)),
      );
      for (const result of results) {
        if (result.status === 'rejected') failures.push(result.reason);
      }
    } catch (error) {
      failures.push(error);
    }
  }

  await removeSelected(
    () => api.getAllScheduledNotificationsAsync(),
    (identifier) => api.cancelScheduledNotificationAsync(identifier),
  );
  await removeSelected(
    async () => (await api.getPresentedNotificationsAsync()).map(({ request }) => request),
    (identifier) => api.dismissNotificationAsync(identifier),
  );
  if (failures.length > 0) {
    throw new Error(`The phone refused ${String(failures.length)} calls to remove notifications.`, {
      cause: failures[0],
    });
  }
}

function isOwned(notification: ExpoScheduledNotification, namespaces: readonly string[]): boolean {
  const { identifier, marker } = pendingNotification(notification);
  return namespaces.some((namespace) => isOwnedBy(namespace, identifier, marker));
}
