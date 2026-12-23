import { Fragment, type ReactElement, type ReactNode } from 'react';
import type { DetailRouteState } from '@baukit/navigation';

interface DetailRouteStateViewProps<T> {
  /** The id from the address. Another one starts the page anew, so a draft of the last record goes. */
  readonly record: string;
  readonly state: DetailRouteState<T>;
  readonly onExit: () => void;
  readonly renderReady: (value: T) => ReactNode;
}

interface ExitControlProps {
  readonly status: Exclude<DetailRouteState<unknown>['status'], 'ready'>;
  readonly onExit: () => void;
}

export function DetailRouteStateView<T>({
  record,
  state,
  onExit,
  renderReady,
}: DetailRouteStateViewProps<T>): ReactNode {
  if (state.status === 'ready') {
    return <Fragment key={record}>{renderReady(state.value)}</Fragment>;
  }

  const content = {
    loading: ['Loading detail', 'Please wait while the detail loads.'],
    invalid: ['Invalid link', 'This link does not contain a valid detail identifier.'],
    'not-found': ['Detail not found', 'The requested detail is no longer available.'],
    error: ['Could not load detail', 'Check your connection and try again.'],
  }[state.status];

  return (
    <section
      className="panel route-state"
      aria-busy={state.status === 'loading'}
      aria-live={state.status === 'error' ? 'assertive' : 'polite'}
      role={state.status === 'error' ? 'alert' : 'status'}
    >
      <h2>{content[0]}</h2>
      <p className={state.status === 'error' ? 'error' : 'muted'}>{content[1]}</p>
      <ExitControl status={state.status} onExit={onExit} />
    </section>
  );
}

function ExitControl({ status, onExit }: ExitControlProps): ReactElement | null {
  if (status === 'loading') return null;
  if (status !== 'not-found') {
    return (
      <button className="action secondary" type="button" onClick={onExit}>
        Back to items
      </button>
    );
  }
  return (
    <a
      className="action secondary"
      href="/"
      onClick={(event) => {
        event.preventDefault();
        onExit();
      }}
    >
      Back to items
    </a>
  );
}
