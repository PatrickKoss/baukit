{% raw -%}
// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { checkSettingsGroups, type SettingsApp } from '@baukit/preferences-core/settings';
import axe from 'axe-core';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import packageJson from '../../package.json';
import { languageChoice } from '../localization/language';
import * as runtime from '../runtime-config';
import { TEST_RUNTIME_CONFIG } from '../test-runtime-config';
import { appearance, DEFAULT_APPEARANCE } from './appearance';
import { SettingsPage } from './settings-page';

/** What this app does. The test requires a group for each line that is true. */
const APP: SettingsApp = { notifies: false, connects: {% endraw %}{{ 'true' if context.backend and context.auth_enabled else 'false' }}{% raw %}, syncs: false };

const choose = vi.fn();

beforeEach(() => {
  appearance.set(DEFAULT_APPEARANCE);
  languageChoice.set('en');
});

afterEach(() => {
  cleanup();
  choose.mockReset();
  languageChoice.set('system');
  runtime.setRuntimeConfig(TEST_RUNTIME_CONFIG);
});

function renderSettings() {
  return render(<SettingsPage analytics={{ consent: 'unknown', choose }} />);
}

it.each(['en', 'de'] as const)('shows the groups of the settings contract in %s', (locale) => {
  languageChoice.set(locale);
  const { container } = renderSettings();
  const groups = [...container.querySelectorAll<HTMLElement>('[data-settings-group]')].map(
    (group) => ({
      id: group.dataset['settingsGroup'] ?? '',
      label: within(group).getByRole('heading', { level: 2 }).textContent,
    }),
  );
  expect(checkSettingsGroups({ app: APP, locale, groups })).toEqual([]);
});

it('applies the mode, both colors and the language on selection', () => {
  renderSettings();
  fireEvent.click(screen.getByRole('radio', { name: 'Dark' }));
  const color = (group: string) =>
    within(screen.getByRole('group', { name: group })).getByRole('radio', { name: 'Plum' });
  fireEvent.click(color('Primary color'));
  expect(appearance.get()).toEqual({ mode: 'dark', primary: 'plum', secondary: 'product' });
  fireEvent.click(color('Secondary color'));
  expect(appearance.get()).toEqual({ mode: 'dark', primary: 'plum', secondary: 'plum' });

  fireEvent.click(screen.getByRole('radio', { name: 'Deutsch' }));
  expect(screen.getByRole('heading', { level: 1, name: 'App-Einstellungen' })).toBeTruthy();
});

it('asks for usage analytics in the privacy group', () => {
  renderSettings();
  fireEvent.click(screen.getByRole('button', { name: 'Deny' }));
  expect(choose).toHaveBeenCalledWith('denied');
});

it('shows the version of the build, only configured legal pages and no sign out', () => {
  runtime.setRuntimeConfig({
    ...TEST_RUNTIME_CONFIG,
    imprintUrl: 'https://example.test/imprint',
    accessibilityUrl: 'https://example.test/accessibility',
  });
  renderSettings();
  expect(screen.getByText(`Version ${packageJson.version}`)).toBeTruthy();
  const about = within(screen.getByRole('region', { name: 'About and legal' }));
  expect(about.getAllByRole('link').map((link) => link.getAttribute('href'))).toEqual([
    'https://example.test/imprint',
    'https://example.test/accessibility',
  ]);
  expect(screen.queryByRole('button', { name: 'Sign out' })).toBeNull();
});

it('has no serious or critical axe violations', async () => {
  const { container } = renderSettings();
  const { violations } = await axe.run(container, {
    rules: { 'color-contrast': { enabled: false } },
  });
  expect(violations.filter(({ impact }) => impact === 'serious' || impact === 'critical')).toEqual(
    [],
  );
});
{% endraw -%}
