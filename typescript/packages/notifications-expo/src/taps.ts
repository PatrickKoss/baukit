import type * as ExpoNotifications from 'expo-notifications';
import type { NotificationResponse } from 'expo-notifications';

/** The key in `content.data` that holds the route a tap opens. */
export const NOTIFICATION_ROUTE_DATA_KEY = 'route';

export type ExpoNotificationTapsApi = Pick<
  typeof ExpoNotifications,
  | 'addNotificationResponseReceivedListener'
  | 'clearLastNotificationResponse'
  | 'getLastNotificationResponse'
  | 'DEFAULT_ACTION_IDENTIFIER'
>;

export interface NotificationTapOptions<Route extends string> {
  /** Turns the untrusted route into one of the app's routes, or `null`. Use `createRouteGuard` from `@baukit/navigation`. */
  readonly parseRoute: (value: unknown) => Route | null;
  readonly open: (route: Route) => void;
}

/**
 * Opens the route of each tapped notification, including the tap that started the app.
 * Returns a function that stops listening.
 */
export function openNotificationTaps<Route extends string>(
  api: ExpoNotificationTapsApi,
  options: NotificationTapOptions<Route>,
): () => void {
  let handled: string | undefined;
  function handle(response: NotificationResponse): void {
    if (response.actionIdentifier !== api.DEFAULT_ACTION_IDENTIFIER) return;
    const { date, request } = response.notification;
    const tap = `${String(date)}:${request.identifier}`;
    if (tap === handled) return;
    handled = tap;
    api.clearLastNotificationResponse();
    const route = options.parseRoute(request.content.data?.[NOTIFICATION_ROUTE_DATA_KEY]);
    if (route !== null) options.open(route);
  }
  const subscription = api.addNotificationResponseReceivedListener(handle);
  const startedBy = api.getLastNotificationResponse();
  if (startedBy !== null) handle(startedBy);
  return () => {
    subscription.remove();
  };
}
