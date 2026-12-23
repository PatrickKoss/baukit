// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest';

const platform = { OS: 'web' as string };
const announceForAccessibility = vi.fn<(message: string) => void>();
const announceForAccessibilityWithOptions =
  vi.fn<(message: string, options: { queue?: boolean }) => void>();

vi.mock('react-native', () => ({
  get Platform() {
    return platform;
  },
  AccessibilityInfo: {
    announceForAccessibility: (message: string) => {
      announceForAccessibility(message);
    },
    announceForAccessibilityWithOptions: (message: string, options: { queue?: boolean }) => {
      announceForAccessibilityWithOptions(message, options);
    },
  },
}));

import { announce, DEFAULT_LIVE_REGION_ID } from './announce.js';

function region(id: string = DEFAULT_LIVE_REGION_ID): HTMLElement | null {
  return document.getElementById(id);
}

afterEach(() => {
  announceForAccessibility.mockReset();
  announceForAccessibilityWithOptions.mockReset();
  platform.OS = 'web';
  document.body.innerHTML = '';
});

describe('announce on native', () => {
  it.each(['ios', 'android'])('queues every message on %s', (os) => {
    platform.OS = os;

    announce('  First  ');
    announce('Second');

    expect(announceForAccessibilityWithOptions.mock.calls).toEqual([
      ['First', { queue: true }],
      ['Second', { queue: true }],
    ]);
    expect(announceForAccessibility).not.toHaveBeenCalled();
    expect(region()).toBeNull();
  });

  it.each(['ios', 'android'])('does not queue an assertive message on %s', (os) => {
    platform.OS = os;

    announce('  Set saved  ', { assertive: true });

    expect(announceForAccessibility).toHaveBeenCalledWith('Set saved');
    expect(announceForAccessibilityWithOptions).not.toHaveBeenCalled();
  });

  it('drops a blank message', () => {
    platform.OS = 'ios';

    announce('   ');

    expect(announceForAccessibility).not.toHaveBeenCalled();
    expect(announceForAccessibilityWithOptions).not.toHaveBeenCalled();
  });
});

describe('announce on React Native Web', () => {
  it('writes into the live region instead of the native API', async () => {
    announce('  Import complete  ', { assertive: true, liveRegionId: 'product-announcer' });

    expect(announceForAccessibility).not.toHaveBeenCalled();
    expect(announceForAccessibilityWithOptions).not.toHaveBeenCalled();
    await vi.waitFor(() => {
      expect(region('product-announcer')?.textContent).toBe('Import complete');
    });
    expect(region('product-announcer')?.getAttribute('aria-live')).toBe('assertive');
  });
});
