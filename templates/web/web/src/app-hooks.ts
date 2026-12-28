import { useCallback, useEffect, useState } from 'react';
import type { ConsentState } from '@baukit/analytics-core';

import { analytics } from './analytics';
import type { Item } from './api';

/** Records `items_viewed` once items load, if the user allowed analytics. */
export function useItemsViewedEvent(
  items: readonly Item[] | undefined,
  consent: ConsentState,
): void {
  useEffect(() => {
    if (items !== undefined && consent === 'granted') {
      analytics.capture({ name: 'items_viewed', properties: { count: items.length } });
    }
  }, [consent, items]);
}

/** The query and the path of the page, refreshed when the navigation shell reports a change. */
export function useLocationSearch(): readonly [search: string, refresh: () => void, path: string] {
  const [search, setSearch] = useState(window.location.search);
  const [path, setPath] = useState(window.location.pathname);
  const refresh = useCallback((): void => {
    setSearch(window.location.search);
    setPath(window.location.pathname);
  }, []);
  return [search, refresh, path];
}
