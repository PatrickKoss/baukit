import {
  decodeOwnedNotificationMarker,
  OWNED_NOTIFICATION_DATA_KEY,
  type PendingNotification,
} from '@baukit/notifications-core';

/** The parts of Expo's scheduled request that identify it. Native code sends `null` data. */
export interface ExpoScheduledNotification {
  readonly identifier: string;
  readonly content: { readonly data?: Readonly<Record<string, unknown>> | null };
}

export function pendingNotification(request: ExpoScheduledNotification): PendingNotification {
  return {
    identifier: request.identifier,
    marker: decodeOwnedNotificationMarker(request.content.data?.[OWNED_NOTIFICATION_DATA_KEY]),
  };
}
