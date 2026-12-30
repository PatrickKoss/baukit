// @vitest-environment jsdom

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

const listItems = vi.hoisted(() => vi.fn());
vi.mock('./api', () => ({
  listItems,
  telemetry: { captureError: () => Promise.resolve() },
}));
vi.mock('./accessible-dialog', () => ({ AccessibleDialogExample: () => null }));

import { App } from './App';
import { PRODUCT_NAME } from './product';
import { untranslated } from './test-untranslated';
import { APP_VERSION } from './version';

const ITEM_ID = '5d9f0d62-8f0e-4d53-9c39-0f6d3f6f1a11';
const NAMES = [
  PRODUCT_NAME,
  ITEM_ID,
  `Version ${APP_VERSION}`,
  'English',
  'Deutsch',
  'System',
  'Pink',
  'Orange',
];

async function openApp(address = '/') {
  window.history.replaceState(null, '', address);
  render(
    <QueryClientProvider
      client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
    >
      <App />
    </QueryClientProvider>,
  );
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

beforeEach(() => {
  localStorage.clear();
  listItems.mockReset().mockResolvedValue([]);
});
afterEach(cleanup);

it('translates the start page without items and with each analytics choice', async () => {
  await openApp();
  expect(await screen.findByText('No items yet.')).toBeDefined();
  expect(untranslated(NAMES)).toEqual([]);

  for (const choice of ['Allow analytics', 'Deny analytics']) {
    fireEvent.click(screen.getByRole('button', { name: choice }));
    expect(untranslated(NAMES)).toEqual([]);
  }
});

it('translates the start page while the items load and after that failed', async () => {
  listItems.mockReturnValue(new Promise(() => undefined));
  await openApp();
  expect(await screen.findByText('Loading items…')).toBeDefined();
  expect(untranslated(NAMES)).toEqual([]);
  cleanup();

  listItems.mockRejectedValue(new Error('offline'));
  await openApp();
  expect(await screen.findByText('Could not load the items.')).toBeDefined();
  expect(untranslated(NAMES)).toEqual([]);
});

it('translates every state of the item page', async () => {
  listItems.mockResolvedValue([{ id: ITEM_ID, name: 'ITEM' }]);
  await openApp(`/?item=${ITEM_ID}`);
  expect(await screen.findByRole('heading', { name: 'Item detail' })).toBeDefined();
  expect(untranslated(NAMES)).toEqual([]);
  cleanup();

  await openApp('/?item=unknown');
  expect(await screen.findByText('Invalid link')).toBeDefined();
  expect(untranslated(NAMES)).toEqual([]);
  cleanup();

  await openApp('/?item=00000000-0000-4000-8000-000000000000');
  expect(await screen.findByText('Detail not found')).toBeDefined();
  expect(untranslated(NAMES)).toEqual([]);
  cleanup();

  listItems.mockReturnValue(new Promise(() => undefined));
  await openApp(`/?item=${ITEM_ID}`);
  expect(await screen.findByText('Loading detail')).toBeDefined();
  expect(untranslated(NAMES)).toEqual([]);
  cleanup();

  listItems.mockRejectedValue(new Error('offline'));
  await openApp(`/?item=${ITEM_ID}`);
  expect(await screen.findByText('Could not load detail')).toBeDefined();
  expect(untranslated(NAMES)).toEqual([]);
});

it('translates the settings page', async () => {
  await openApp('/?page=settings');
  expect(untranslated(NAMES)).toEqual([]);
});
