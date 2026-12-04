import type { NotificationResponse } from 'expo-notifications';
import { describe, expect, it, vi } from 'vitest';

import { openNotificationTaps, type ExpoNotificationTapsApi } from './index.js';

const DEFAULT_ACTION = 'expo.modules.notifications.actions.DEFAULT';

function tap(
  data: Record<string, unknown> | null,
  overrides: { date?: number; action?: string } = {},
) {
  return {
    actionIdentifier: overrides.action ?? DEFAULT_ACTION,
    notification: {
      date: overrides.date ?? 1,
      request: { identifier: 'reminder', content: { data }, trigger: null },
    },
  } as unknown as NotificationResponse;
}

function parseRoute(value: unknown): '/plan' | null {
  return value === '/plan' ? value : null;
}

function setup(startedBy: NotificationResponse | null = null) {
  const listeners = new Set<(response: NotificationResponse) => void>();
  const open = vi.fn<(route: '/plan') => void>();
  const clearLastNotificationResponse = vi.fn();
  const api: ExpoNotificationTapsApi = {
    DEFAULT_ACTION_IDENTIFIER: DEFAULT_ACTION,
    getLastNotificationResponse: () => startedBy,
    clearLastNotificationResponse,
    addNotificationResponseReceivedListener: (listener) => {
      listeners.add(listener);
      return { remove: () => listeners.delete(listener) };
    },
  };
  const stop = openNotificationTaps(api, { parseRoute, open });
  const emit = (response: NotificationResponse): void => {
    listeners.forEach((listener) => {
      listener(response);
    });
  };
  return { clearLastNotificationResponse, emit, open, stop };
}

describe('openNotificationTaps', () => {
  it('opens the route of a tapped notification until it is stopped', () => {
    const { emit, open, stop } = setup();
    emit(tap({ route: '/plan' }));
    emit(tap({ route: '/plan' }, { date: 2 }));
    expect(open.mock.calls).toEqual([['/plan'], ['/plan']]);
    stop();
    emit(tap({ route: '/plan' }, { date: 3 }));
    expect(open).toHaveBeenCalledTimes(2);
  });

  it('opens the tap that started the app once and clears it', () => {
    const startedBy = tap({ route: '/plan' });
    const { clearLastNotificationResponse, emit, open } = setup(startedBy);
    emit(startedBy);
    expect(open).toHaveBeenCalledOnce();
    expect(clearLastNotificationResponse).toHaveBeenCalledOnce();
  });

  it.each([{ route: 'https://evil.test' }, { route: '//evil.test' }, { route: 1 }, {}, null])(
    'opens nothing for the data %j',
    (data) => {
      const { emit, open } = setup();
      emit(tap(data));
      expect(open).not.toHaveBeenCalled();
    },
  );

  it('ignores custom action buttons', () => {
    const { emit, open } = setup();
    emit(tap({ route: '/plan' }, { action: 'snooze' }));
    expect(open).not.toHaveBeenCalled();
  });
});
