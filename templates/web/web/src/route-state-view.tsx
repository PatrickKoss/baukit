import { Fragment, type ReactElement, type ReactNode } from 'react';
import type { DetailRouteState } from '@baukit/navigation';

import { useCatalog } from './localization/catalog';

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
  const { detailState } = useCatalog();
  if (state.status === 'ready') {
    return <Fragment key={record}>{renderReady(state.value)}</Fragment>;
  }

  const { title, text } = detailState[state.status];

  return (
    <section
      className="panel route-state"
      aria-busy={state.status === 'loading'}
      aria-live={state.status === 'error' ? 'assertive' : 'polite'}
      role={state.status === 'error' ? 'alert' : 'status'}
    >
      <h2>{title}</h2>
      <p className={state.status === 'error' ? 'error' : 'muted'}>{text}</p>
      <ExitControl status={state.status} onExit={onExit} />
    </section>
  );
}

function ExitControl({ status, onExit }: ExitControlProps): ReactElement | null {
  const { backToItems } = useCatalog().home;
  if (status === 'loading') return null;
  if (status !== 'not-found') {
    return (
      <button className="action secondary" type="button" onClick={onExit}>
        {backToItems}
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
      {backToItems}
    </a>
  );
}
