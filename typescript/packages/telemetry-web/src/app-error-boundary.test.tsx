// @vitest-environment jsdom
import { cleanup, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';

import { AppErrorBoundary } from './index.js';

const copy = { title: 'It broke', detail: 'Reload the page.', reload: 'Reload' };

function Broken(): never {
  throw new Error('render failed');
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it('reports a throwing app and shows the failure screen', () => {
  vi.spyOn(console, 'error').mockImplementation(() => undefined);
  const captureError = vi.fn(() => Promise.resolve());

  render(
    <AppErrorBoundary telemetry={{ captureError }} copy={copy}>
      <Broken />
    </AppErrorBoundary>,
  );

  expect(captureError).toHaveBeenCalledOnce();
  expect(screen.getByRole('alert', { name: 'It broke' }).textContent).toContain('Reload the page.');
  expect(screen.getByRole('button', { name: 'Reload' })).toBeTruthy();
});

it('shows the app while nothing throws', () => {
  const captureError = vi.fn(() => Promise.resolve());

  render(
    <AppErrorBoundary telemetry={{ captureError }} copy={copy}>
      <p>content</p>
    </AppErrorBoundary>,
  );

  expect(screen.getByText('content')).toBeTruthy();
  expect(captureError).not.toHaveBeenCalled();
});
