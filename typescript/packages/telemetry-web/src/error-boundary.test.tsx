// @vitest-environment jsdom
import { render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';

import { createTelemetryClient, TelemetryErrorBoundary } from './core.js';
import { RecordingFetch } from './test-support.js';

function Broken(): never {
  throw new SyntaxError('render failed');
}

describe('TelemetryErrorBoundary', () => {
  it('reports a render error with the component name and shows the fallback', async () => {
    const recording = new RecordingFetch();
    const telemetry = createTelemetryClient({
      endpoint: 'https://api.example.test/telemetry/v1/logs',
      appVersion: '1',
      fetch: recording.fetch,
    });
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined);

    render(
      <TelemetryErrorBoundary client={telemetry} fallback={<p>Something went wrong</p>}>
        <Broken />
      </TelemetryErrorBoundary>,
    );
    await vi.waitFor(() => {
      expect(recording.reports).toHaveLength(1);
    });
    consoleError.mockRestore();

    expect(screen.getByText('Something went wrong')).toBeTruthy();
    expect(recording.reports[0]?.attributes).toMatchObject({
      'exception.type': 'SyntaxError',
      'component.name': 'root',
    });
  });

  it('renders the children again after the fallback calls reset', async () => {
    let broken = true;
    function Flaky() {
      if (broken) {
        throw new Error('flaky');
      }
      return <p>recovered</p>;
    }
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined);

    render(
      <TelemetryErrorBoundary
        client={{ captureError: () => Promise.resolve() }}
        fallback={(reset) => (
          <button
            type="button"
            onClick={() => {
              broken = false;
              reset();
            }}
          >
            retry
          </button>
        )}
      >
        <Flaky />
      </TelemetryErrorBoundary>,
    );
    screen.getByText('retry').click();
    consoleError.mockRestore();

    expect(await screen.findByText('recovered')).toBeTruthy();
  });

  it('renders its children when nothing throws', () => {
    render(
      <TelemetryErrorBoundary client={{ captureError: vi.fn() }} fallback={<p>fallback</p>}>
        <p>content</p>
      </TelemetryErrorBoundary>,
    );

    expect(screen.getByText('content')).toBeTruthy();
  });
});
