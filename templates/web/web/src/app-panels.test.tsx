// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';

import { ItemsFailure } from './app-panels';

afterEach(cleanup);

it('shows a translated text and a retry instead of the error of the API', () => {
  const retry = vi.fn(() => Promise.resolve());
  render(<ItemsFailure error={new Error('HTTP 500 from pod-7')} onRetry={retry} />);

  const alert = screen.getByRole('alert');
  expect(alert.textContent).toContain('Could not load the items.');
  expect(alert.textContent).not.toContain('pod-7');
  fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
  expect(retry).toHaveBeenCalledTimes(1);
});

it('shows nothing while the items are fine', () => {
  render(<ItemsFailure error={null} onRetry={() => Promise.resolve()} />);
  expect(screen.queryByRole('alert')).toBeNull();
});
