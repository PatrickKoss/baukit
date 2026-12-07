import {
  createOwnedNotificationScheduler,
  decodeOwnedNotificationMarker,
  encodeOwnedNotificationMarker,
  NotificationPlanError,
  OWNED_NOTIFICATION_DATA_KEY,
  type NotificationPermission,
  type NotificationPlatform,
  type OwnedNotificationScheduler,
  type OwnedNotificationScheduleRequest,
  type OwnedNotificationSchedulerOptions,
  type PendingNotification,
} from '@baukit/notifications-core';
import type * as ExpoNotifications from 'expo-notifications';
import type { NotificationContentInput, SchedulableTriggerInputTypes } from 'expo-notifications';

export {
  NOTIFICATION_ROUTE_DATA_KEY,
  openNotificationTaps,
  type ExpoNotificationTap,
  type ExpoNotificationTapsApi,
  type NotificationTapOptions,
} from './taps.js';

export const IOS_PENDING_NOTIFICATION_LIMIT = 64;

/** The parts of Expo's permission response that decide whether the app may notify. */
export interface ExpoNotificationPermission {
  readonly granted: boolean;
  readonly status: string;
  readonly ios?: { readonly status: number };
}

/** The parts of Expo's scheduled request that identify it. Native code sends `null` data. */
export interface ExpoScheduledNotification {
  readonly identifier: string;
  readonly content: { readonly data?: Readonly<Record<string, unknown>> | null };
}

export interface ExpoDateNotification<DateType extends string> {
  readonly identifier: string;
  readonly content: NotificationContentInput;
  readonly trigger: { type: DateType; date: number; channelId?: string };
}

/** The calls this adapter makes on the `expo-notifications` module. */
export interface ExpoNotificationsApi<
  DateType extends string = SchedulableTriggerInputTypes.DATE,
> extends Pick<typeof ExpoNotifications, 'cancelScheduledNotificationAsync'> {
  readonly SchedulableTriggerInputTypes: { readonly DATE: DateType };
  readonly IosAuthorizationStatus: Readonly<
    Record<'AUTHORIZED' | 'EPHEMERAL' | 'PROVISIONAL', number>
  >;
  getAllScheduledNotificationsAsync(): Promise<readonly ExpoScheduledNotification[]>;
  getPermissionsAsync(): Promise<ExpoNotificationPermission>;
  scheduleNotificationAsync(request: ExpoDateNotification<DateType>): Promise<string>;
}

export interface ExpoNotificationContent {
  readonly content: NotificationContentInput;
  readonly channelId?: string;
}

export type ExpoOwnedNotificationSchedulerOptions = OwnedNotificationSchedulerOptions;

const UNDETERMINED = 'undetermined';

export function createExpoNotificationPlatform<DateType extends string>(
  api: ExpoNotificationsApi<DateType>,
): NotificationPlatform<ExpoNotificationContent> {
  return {
    async list() {
      const requests = await api.getAllScheduledNotificationsAsync();
      return requests.map(pendingNotification);
    },
    cancel(identifier) {
      return api.cancelScheduledNotificationAsync(identifier);
    },
    async permission() {
      return permissionFrom(api, await api.getPermissionsAsync());
    },
    async schedule(request) {
      await api.scheduleNotificationAsync({
        identifier: request.identifier,
        content: contentWithMarker(request),
        trigger: dateTrigger(api, request),
      });
    },
  };
}

export function createExpoOwnedNotificationScheduler<DateType extends string>(
  api: ExpoNotificationsApi<DateType>,
  options: ExpoOwnedNotificationSchedulerOptions = {},
): OwnedNotificationScheduler<ExpoNotificationContent> {
  const scheduler = createOwnedNotificationScheduler(createExpoNotificationPlatform(api), options);
  return {
    replaceOwned(owner, desired, replaceOptions) {
      const reserved = desired.find((entry) => hasReservedKey(entry.content.content));
      if (reserved !== undefined) {
        return Promise.reject(new NotificationPlanError('reserved_data_key', reserved.logicalId));
      }
      return scheduler.replaceOwned(owner, desired, replaceOptions);
    },
  };
}

function pendingNotification(request: ExpoScheduledNotification): PendingNotification {
  return {
    identifier: request.identifier,
    marker: decodeOwnedNotificationMarker(request.content.data?.[OWNED_NOTIFICATION_DATA_KEY]),
  };
}

function hasReservedKey(content: NotificationContentInput): boolean {
  return content.data !== undefined && Object.hasOwn(content.data, OWNED_NOTIFICATION_DATA_KEY);
}

function contentWithMarker(
  request: OwnedNotificationScheduleRequest<ExpoNotificationContent>,
): NotificationContentInput {
  const { content } = request.content;
  return {
    ...content,
    data: {
      ...content.data,
      [OWNED_NOTIFICATION_DATA_KEY]: encodeOwnedNotificationMarker(request.marker),
    },
  };
}

function dateTrigger<DateType extends string>(
  api: ExpoNotificationsApi<DateType>,
  request: OwnedNotificationScheduleRequest<ExpoNotificationContent>,
): ExpoDateNotification<DateType>['trigger'] {
  const trigger = {
    type: api.SchedulableTriggerInputTypes.DATE,
    date: request.marker.epochMilliseconds,
  };
  const { channelId } = request.content;
  return channelId === undefined ? trigger : { ...trigger, channelId };
}

function permissionFrom(
  api: Pick<ExpoNotificationsApi, 'IosAuthorizationStatus'>,
  permission: ExpoNotificationPermission,
): NotificationPermission {
  const iosStatus = permission.ios?.status;
  if (
    permission.granted ||
    iosStatus === api.IosAuthorizationStatus.AUTHORIZED ||
    iosStatus === api.IosAuthorizationStatus.PROVISIONAL ||
    iosStatus === api.IosAuthorizationStatus.EPHEMERAL
  ) {
    return 'granted';
  }
  return permission.status === UNDETERMINED ? 'undetermined' : 'denied';
}
