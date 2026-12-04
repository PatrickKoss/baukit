import { createElement, useId, type ReactElement, type ReactNode } from 'react';

import type { TelemetryClient } from './client.js';
import { TelemetryErrorBoundary } from './error-boundary.js';

export interface FailureScreenProps {
  readonly title: string;
  readonly detail: string;
  /** Label of the button that reloads the page. */
  readonly reload: string;
}

/** A full-page alert with a reload button, for when the app cannot render. */
export function FailureScreen({ title, detail, reload }: FailureScreenProps): ReactElement {
  const titleId = useId();
  const onClick = (): void => {
    window.location.reload();
  };
  return createElement(
    'main',
    { className: 'shell' },
    createElement(
      'section',
      { className: 'panel', role: 'alert', 'aria-labelledby': titleId },
      createElement('h1', { id: titleId }, title),
      createElement('p', null, detail),
      createElement('button', { type: 'button', onClick }, reload),
    ),
  );
}

export interface AppErrorBoundaryProps {
  readonly telemetry: Pick<TelemetryClient, 'captureError'>;
  readonly copy: FailureScreenProps;
  readonly children?: ReactNode;
}

/** The app's root error boundary. Reports a render error, then shows a `FailureScreen`. */
export function AppErrorBoundary({
  telemetry,
  copy,
  children,
}: AppErrorBoundaryProps): ReactElement {
  return createElement(
    TelemetryErrorBoundary,
    { client: telemetry, fallback: createElement(FailureScreen, copy) },
    children,
  );
}
