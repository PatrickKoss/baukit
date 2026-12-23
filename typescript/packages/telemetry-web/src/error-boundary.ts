import { Component, type ErrorInfo, type ReactNode } from 'react';

import type { TelemetryClient } from './client.js';
import { sendReport } from './send-report.js';

export interface TelemetryErrorBoundaryProps {
  readonly client: Pick<TelemetryClient, 'captureError'>;
  /** Reported as `component.name`. Defaults to `root`. */
  readonly component?: string;
  /** Shown after a render error. A function gets `reset`, which renders the children again. */
  readonly fallback: ReactNode | ((reset: () => void) => ReactNode);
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
    void sendReport(() =>
      this.props.client.captureError(error, { componentName: this.props.component ?? 'root' }),
    );
  }

  readonly reset = (): void => {
    this.setState({ failed: false });
  };

  override render(): ReactNode {
    if (!this.state.failed) {
      return this.props.children;
    }
    const { fallback } = this.props;
    return typeof fallback === 'function' ? fallback(this.reset) : fallback;
  }
}
