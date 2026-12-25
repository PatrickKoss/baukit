import type { ReactElement, ReactNode } from 'react';
import type { ConsentState } from '@baukit/analytics-core';
import { isAccountChangedError } from '@baukit/api-runtime';
import { backOrReplace, browserNavigation, deriveDetailRouteState } from '@baukit/navigation';

import type { Item } from './api';
import { statusCopy } from './api-status';
import { useCatalog } from './localization/catalog';
import { DetailRouteStateView } from './route-state-view';

const ITEM_ID_PATTERN =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;

function backToItems(): void {
  backOrReplace(browserNavigation(), '/');
}

export interface ItemsResult {
  readonly isPending: boolean;
  readonly error: Error | null;
  readonly data: readonly Item[] | undefined;
}

/** The `?item=` detail route; renders nothing when no item is selected. */
export function ItemDetail({
  detailId,
  items,
}: {
  readonly detailId: string | null;
  readonly items: ItemsResult;
}): ReactElement | null {
  const { home } = useCatalog();
  if (detailId === null) {
    return null;
  }
  const state = deriveDetailRouteState({
    id: detailId,
    isValidId: (id) => ITEM_ID_PATTERN.test(id),
    loading: items.isPending,
    error: items.error,
    value: items.data?.find((item) => item.id === detailId),
  });
  return (
    <DetailRouteStateView<Item>
      record={detailId}
      state={state}
      onExit={backToItems}
      renderReady={(item) => (
        <section className="panel" aria-labelledby="detail-title">
          <h2 id="detail-title">{home.itemDetail}</h2>
          <p>{item.name}</p>
          <button className="action secondary" type="button" onClick={backToItems}>
            {home.backToItems}
          </button>
        </section>
      )}
    />
  );
}

export function LoadFailure({
  children,
  onRetry,
  retryLabel,
}: {
  readonly children: ReactNode;
  readonly onRetry: () => void;
  readonly retryLabel?: string;
}): ReactElement {
  return (
    <div className="load-failure" role="alert">
      <p className="error">{children}</p>
      <button className="action secondary" type="button" onClick={onRetry}>
        {retryLabel ?? statusCopy().retry}
      </button>
    </div>
  );
}

export function ItemsFailure({
  error,
  onRetry,
}: {
  readonly error: Error | null;
  readonly onRetry: () => Promise<unknown>;
}): ReactElement | null {
  if (error === null) return null;
  const { accountChanged, itemsFailed } = statusCopy();
  return (
    <LoadFailure
      onRetry={() => {
        void onRetry();
      }}
    >
      {isAccountChangedError(error) ? accountChanged : itemsFailed}
    </LoadFailure>
  );
}

export function ItemList({ items }: { readonly items: readonly Item[] | undefined }): ReactElement {
  return (
    <ul className="items">
      {items?.map((item) => (
        <li className="item" key={item.id}>
          <strong>{item.name}</strong>
          <span className="item-id">{item.id}</span>
        </li>
      ))}
    </ul>
  );
}

export function ConsentPanel({
  onChoose,
  notice,
  children,
}: {
  readonly onChoose: (next: ConsentState) => void;
  readonly notice?: ReactNode;
  readonly children: ReactNode;
}): ReactElement {
  const { consent } = useCatalog();
  return (
    <aside className="consent" aria-labelledby="privacy-title">
      <h2 id="privacy-title">{consent.title}</h2>
      <p className="muted">{children}</p>
      {notice}
      <div className="actions">
        <button
          className="action"
          type="button"
          onClick={() => {
            onChoose('granted');
          }}
        >
          {consent.allow}
        </button>
        <button
          className="action secondary"
          type="button"
          onClick={() => {
            onChoose('denied');
          }}
        >
          {consent.deny}
        </button>
      </div>
    </aside>
  );
}
