import { useCallback, useState } from 'react';
import type { ApiRequestInit } from '@baukit/api-runtime';
import type { SelectableObject } from '@baukit/api-runtime/permissions';

import { permissionsClient } from './client';
import { useAccountLoad } from './use-account-load';

/** `undefined` in `name` is an object that no longer exists. */
export type ObjectName =
  | { readonly status: 'known'; readonly name: string | undefined }
  | { readonly status: 'loading' | 'failed' };

export interface ObjectNames {
  readonly nameOf: (id: string) => ObjectName;
  /** Keeps the name of an object that the person chose from the list. */
  readonly keep: (object: SelectableObject) => void;
  readonly failed: boolean;
  readonly retry: () => void;
}

/** The names of the chosen objects, in memory only. `ids` counts when the form opens. */
export function useObjectNames(type: string, ids: readonly string[]): ObjectNames {
  const [first] = useState(ids);
  const [picked, setPicked] = useState<ReadonlyMap<string, string>>(new Map());
  const { latest, retry, state } = useAccountLoad(
    useCallback(
      (init: ApiRequestInit) => permissionsClient.chosenObjects(type, first, init),
      [first, type],
    ),
  );
  const failed = state.status === 'failed';
  return {
    nameOf: (id) => {
      const name = picked.get(id);
      if (name !== undefined) return { status: 'known', name };
      if (latest === undefined) return { status: failed ? 'failed' : 'loading' };
      return { status: 'known', name: latest.find((object) => object.id === id)?.name };
    },
    keep: ({ id, name }) => {
      setPicked((names) => new Map(names).set(id, name));
    },
    failed: failed && latest === undefined,
    retry,
  };
}

interface Request {
  readonly cursor: string | undefined;
  /** The objects before the ones that this request reads. */
  readonly shown: readonly SelectableObject[];
}

export interface ObjectList {
  /** `undefined` until the first objects arrived. */
  readonly objects: readonly SelectableObject[] | undefined;
  /** How many objects the list had before the last press on "Show more", once its answer is here. */
  readonly shownBefore: number | undefined;
  readonly hasMore: boolean;
  readonly loading: boolean;
  readonly failed: boolean;
  /** Reads the next objects, or again what failed. */
  readonly load: () => void;
}

/** The objects of one search. Render another search with another `key`. */
export function useObjectList(type: string, search: string): ObjectList {
  const [request, setRequest] = useState<Request>({ cursor: undefined, shown: [] });
  const { latest, retry, state } = useAccountLoad(
    useCallback(
      async (init: ApiRequestInit) => {
        const { cursor, shown } = request;
        const page = await permissionsClient.selectableObjects(
          type,
          { search, cursor },
          { ...init, passNetworkHold: cursor !== undefined || init.passNetworkHold === true },
        );
        const seen = new Set(shown.map(({ id }) => id));
        const added = page.items.filter(({ id }) => !seen.has(id));
        return { objects: [...shown, ...added], next: page.nextCursor ?? undefined };
      },
      [request, search, type],
    ),
  );
  const loading = state.status === 'running';
  const failed = state.status === 'failed';
  const isNextPage = request.cursor !== undefined;
  return {
    objects: latest?.objects ?? (isNextPage ? request.shown : undefined),
    shownBefore: isNextPage && latest !== undefined ? request.shown.length : undefined,
    hasMore: latest === undefined || latest.next !== undefined,
    loading,
    failed,
    load: () => {
      if (loading) return;
      if (latest === undefined) retry();
      else if (latest.next !== undefined) {
        setRequest({ cursor: latest.next, shown: latest.objects });
      }
    },
  };
}
