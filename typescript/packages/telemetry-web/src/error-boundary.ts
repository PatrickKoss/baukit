import { Component, type ErrorInfo, type ReactNode } from 'react';

import type { TelemetryClient } from './client.js';

export interface TelemetryErrorBoundaryProps {
  readonly client: Pick<TelemetryClient, 'captureError'>;
  /** Reported as `component.name`. Defaults to `root`. */
  readonly component?: string;
  readonly fallback: ReactNode;
  readonly children?: ReactNode;
}

interface TelemetryErrorBoundaryState {
  readonly failed: boolean;
}

/** Reports a render error to the relay and shows `fallback`. Place one at the app root. */
export class TelemetryErrorBoundary extends Component<
  TelemetryErrorBoundaryProps,
  TelemetryErrorBoundaryState
> {
  override state: TelemetryErrorBoundaryState = { failed: false };

  static getDerivedStateFromError(): TelemetryErrorBoundaryState {
    return { failed: true };
  }

  override componentDidCatch(error: unknown, _info: ErrorInfo): void {
    void this.props.client.captureError(error, { componentName: this.props.component ?? 'root' });
  }

  override render(): ReactNode {
    return this.state.failed ? this.props.fallback : this.props.children;
  }
}
