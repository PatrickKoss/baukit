// @vitest-environment jsdom
import { readFileSync } from 'node:fs';
import { join } from 'node:path';

import { checkAccentPresets } from '@baukit/ui-tokens';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import { languageChoice } from '../localization/language';
import { ACCENT_PRESETS, ACCENT_SURFACES } from './accent-presets';
import { appearance, DEFAULT_APPEARANCE, presetColor } from './appearance';
import { followSettings } from './follow-settings';

const root = document.documentElement;

function systemMode(dark: boolean) {
  const listeners: (() => void)[] = [];
  const query = {
    matches: dark,
    addEventListener: (_type: string, listener: () => void) => {
      listeners.push(listener);
    },
  };
  return {
    query,
    change: (next: boolean) => {
      query.matches = next;
      for (const listener of listeners) listener();
    },
  };
}

beforeEach(() => {
  localStorage.clear();
});

afterEach(() => {
  appearance.set(DEFAULT_APPEARANCE);
  languageChoice.set('system');
});

it('offers only colors that read on the page background', () => {
  expect(checkAccentPresets({ presets: ACCENT_PRESETS, surfaces: ACCENT_SURFACES })).toEqual([]);
});

it.each(['light', 'dark'] as const)(
  'has the accent and background of tokens.css in %s',
  (scheme) => {
    const css = readFileSync(join(import.meta.dirname, '../tokens.css'), 'utf8');
    const block = css.split('[data-theme="dark"]')[scheme === 'light' ? 0 : 1];
    expect(block).toContain(`--bk-color-background-accent: ${presetColor('product', scheme)};`);
    expect(block).toContain(
      `--bk-color-background-primary: ${String(ACCENT_SURFACES[scheme][0])};`,
    );
  },
);

it('follows the system mode and keeps the product colors of the stylesheet', () => {
  const system = systemMode(false);
  followSettings(root, system.query);
  expect(root.dataset['theme']).toBe('light');

  system.change(true);
  expect(root.dataset['theme']).toBe('dark');
  expect(root.getAttribute('style') ?? '').toBe('');
});

it('applies a chosen mode and color at once and removes them for the product color', () => {
  followSettings(root, systemMode(true).query);
  appearance.set({ mode: 'light', primary: 'plum', secondary: 'green' });

  expect(root.dataset['theme']).toBe('light');
  expect(root.style.getPropertyValue('--bk-color-background-accent')).toBe('#7b2d8b');
  expect(root.style.getPropertyValue('--app-color-secondary')).toBe('#2e7d32');

  appearance.set(DEFAULT_APPEARANCE);
  expect(root.style.getPropertyValue('--bk-color-background-accent')).toBe('');
});

it('starts the next visit with the last used appearance and language', async () => {
  appearance.set({ mode: 'dark', primary: 'plum', secondary: 'green' });
  languageChoice.set('de');
  vi.resetModules();
  const nextVisit = await import('./follow-settings');
  root.removeAttribute('style');
  nextVisit.followSettings(root, systemMode(false).query);

  expect(root.dataset['theme']).toBe('dark');
  expect(root.lang).toBe('de');
  expect(root.style.getPropertyValue('--bk-color-background-accent')).toBe('#7b2d8b');
});
