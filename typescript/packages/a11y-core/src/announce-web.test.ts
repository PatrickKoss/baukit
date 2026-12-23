// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('react-native', () => {
  throw new Error('the web announcer must not import react-native');
});

import { announce, DEFAULT_LIVE_REGION_ID } from './announce-web.js';

const LONGEST_STAY_MS = 60_000;
/** Chromium reports page changes up to 350 ms late while the page loads. */
const BROWSER_REPORT_MS = 350;
const LONGEST_WAIT_MS = 1_000;

function region(id: string = DEFAULT_LIVE_REGION_ID): HTMLElement | null {
  return document.getElementById(id);
}

function liveRegion(id: string = DEFAULT_LIVE_REGION_ID): HTMLElement {
  const element = region(id);
  if (element === null) throw new Error(`no live region ${id}`);
  return element;
}

function hear(...parameters: Parameters<typeof announce>): void {
  announce(...parameters);
  vi.advanceTimersByTime(LONGEST_WAIT_MS);
}

function messages(): (string | null)[] {
  return [...liveRegion().children].map(({ textContent }) => textContent);
}

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
  document.body.innerHTML = '';
});

describe('announce on web', () => {
  describe('with a region that is new to the browser', () => {
    it('shows the browser the empty region first, then adds the messages in order', () => {
      announce('First');
      vi.advanceTimersByTime(BROWSER_REPORT_MS);
      announce('Second');
      expect(liveRegion().getAttribute('aria-live')).toBe('polite');
      expect(messages()).toEqual([]);

      vi.advanceTimersByTime(LONGEST_WAIT_MS);
      expect(messages()).toEqual(['First', 'Second']);
    });

    it('raises no error when a test ends its page during the wait', () => {
      announce('First');
      vi.stubGlobal('document', undefined);
      try {
        expect(() => vi.advanceTimersByTime(LONGEST_WAIT_MS)).not.toThrow();
      } finally {
        vi.unstubAllGlobals();
      }
    });

    it('adds the next message at once', () => {
      hear('First');
      announce('Second');
      expect(messages()).toEqual(['First', 'Second']);
    });

    it('waits in an element of the product that was no live region', () => {
      document.body.innerHTML = '<div id="product-announcer"></div>';
      announce('Saved', { liveRegionId: 'product-announcer' });
      expect(liveRegion('product-announcer').getAttribute('aria-live')).toBe('polite');
      expect(liveRegion('product-announcer').textContent).toBe('');
    });

    it('does not wait in a live region that the product rendered', () => {
      document.body.innerHTML = '<div id="product-announcer" aria-live="polite"></div>';
      announce('Saved', { liveRegionId: 'product-announcer' });
      expect(liveRegion('product-announcer').textContent).toBe('Saved');
    });
  });

  it('creates one polite live region under the default id', () => {
    hear('Import complete');

    const live = region();
    expect(live).not.toBeNull();
    expect(live?.getAttribute('aria-live')).toBe('polite');
    expect(live?.getAttribute('role')).toBe('status');
    expect(live?.getAttribute('aria-atomic')).toBe('false');
    expect(live?.textContent).toBe('Import complete');
  });

  it('keeps the region out of sight', () => {
    hear('Saved');

    const style = region()?.style;
    expect(style?.position).toBe('absolute');
    expect(style?.width).toBe('1px');
    expect(style?.overflow).toBe('hidden');
  });

  it('raises urgency when assertive is requested', () => {
    hear('Sync failed', { assertive: true });

    expect(region()?.getAttribute('aria-live')).toBe('assertive');
    expect(region()?.getAttribute('role')).toBe('alert');
  });

  it('keeps two messages of the same moment in one region, each on its own', () => {
    announce('First');
    hear('Second');

    expect(document.querySelectorAll(`#${DEFAULT_LIVE_REGION_ID}`)).toHaveLength(1);
    expect(messages()).toEqual(['First', 'Second']);
  });

  it('keeps an earlier message when an assertive one follows at once', () => {
    announce('Saved');
    hear('Sync failed', { assertive: true });

    expect(messages()).toEqual(['Saved', 'Sync failed']);
  });

  it('removes each message later and leaves the region for the next one', () => {
    hear('First');
    vi.advanceTimersByTime(LONGEST_STAY_MS);
    expect(messages()).toEqual([]);

    hear('Second');
    expect(messages()).toEqual(['Second']);
  });

  it('changes urgency on the region it already created', () => {
    announce('Saved');
    hear('Sync failed', { assertive: true });

    expect(document.querySelectorAll(`#${DEFAULT_LIVE_REGION_ID}`)).toHaveLength(1);
    expect(region()?.getAttribute('aria-live')).toBe('assertive');
  });

  it('places the region under a product-owned id', () => {
    hear('Saved', { liveRegionId: 'product-announcer' });

    expect(region('product-announcer')?.textContent).toBe('Saved');
    expect(region()).toBeNull();
  });

  it('adopts a region the product rendered itself', () => {
    const own = document.createElement('div');
    own.id = 'product-announcer';
    document.body.appendChild(own);

    hear('Saved', { liveRegionId: 'product-announcer' });

    expect(document.querySelectorAll('#product-announcer')).toHaveLength(1);
    expect(own.textContent).toBe('Saved');
    expect(own.getAttribute('aria-atomic')).toBe('false');
  });

  it('adds the same message again, so it is announced twice', () => {
    announce('Set saved');
    hear('Set saved');

    expect(messages()).toEqual(['Set saved', 'Set saved']);
  });

  it('drops a blank message without disturbing the region', () => {
    hear('Set saved');

    hear('   ');

    expect(region()?.textContent).toBe('Set saved');
  });
});
