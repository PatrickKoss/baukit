// @vitest-environment jsdom

import { QueryClientProvider } from '@tanstack/react-query';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';

const listItems = vi.hoisted(() => vi.fn());
vi.mock('./api', () => ({
  listItems,
  telemetry: { captureError: () => Promise.resolve() },
}));

import { App } from './App';
import { createAppQueryClient } from './query-client';

afterEach(cleanup);

it('asks for the items again past the network hold when a person presses the button', async () => {
  listItems.mockRejectedValueOnce(new Error('offline')).mockResolvedValue([]);
  render(
    <QueryClientProvider client={createAppQueryClient()}>
      <App />
    </QueryClientProvider>,
  );

  fireEvent.click(await screen.findByRole('button', { name: 'Retry' }));

  await screen.findByText('No items yet.');
  expect(listItems.mock.calls).toEqual([[{ passNetworkHold: false }], [{ passNetworkHold: true }]]);
});
