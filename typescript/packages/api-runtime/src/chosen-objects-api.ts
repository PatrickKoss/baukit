import { isNonEmptyString, isRecord, isString, nullable } from '@baukit/type-guards';

import { isMissingOr, parsedAnswer } from './answer.js';
import type { ApiRequestInit, FetchImplementation } from './index.js';

/** The objects a token or grant is limited to: a type such as `item` with the IDs of its objects. */
export type ChosenResources = Readonly<Record<string, readonly string[]>>;

export interface SelectableObject {
  readonly id: string;
  readonly name: string;
}

/** 50 objects at most, newest first. */
export interface SelectablePage {
  readonly items: readonly SelectableObject[];
  readonly nextCursor?: string | null;
}

export interface SelectableQuery {
  readonly search?: string | undefined;
  readonly cursor?: string | undefined;
}

/** An object that a token or grant holds. Without `name` it no longer exists. */
export interface ChosenObject {
  readonly id: string;
  readonly name: string | undefined;
}

/** Names are what the person wrote. Keep them in memory, never in storage, a log or analytics. */
export interface SelectableObjectsClient {
  /** One page of the objects of `type` that the signed-in person can choose. */
  readonly selectableObjects: (
    type: string,
    query: SelectableQuery,
    init?: ApiRequestInit,
  ) => Promise<SelectablePage>;
  /** The names of up to 100 chosen objects, in the order of `ids`. */
  readonly chosenObjects: (
    type: string,
    ids: readonly string[],
    init?: ApiRequestInit,
  ) => Promise<readonly ChosenObject[]>;
}

/**
 * An empty list is refused, because a person could read it as "all". A credential never gets wider by
 * an answer that this client does not understand.
 */
export function isChosenResources(value: unknown): value is ChosenResources {
  if (!isRecord(value)) return false;
  const lists = Object.values(value);
  return (
    lists.length > 0 &&
    lists.every((ids) => Array.isArray(ids) && ids.length > 0 && ids.every(isNonEmptyString))
  );
}

function isSelectableObject(value: unknown): value is SelectableObject {
  return isRecord(value) && isNonEmptyString(value['id']) && isString(value['name']);
}

const isCursor = nullable(isNonEmptyString);

function isSelectablePage(value: unknown): value is SelectablePage {
  return (
    isRecord(value) &&
    Array.isArray(value['items']) &&
    value['items'].every(isSelectableObject) &&
    isMissingOr(isCursor, value['nextCursor'])
  );
}

function path(type: string, parameters: Readonly<Record<string, string | undefined>>): string {
  const query = Object.entries(parameters)
    .filter((entry): entry is [string, string] => entry[1] !== undefined && entry[1] !== '')
    .map(([name, value]) => `${name}=${encodeURIComponent(value)}`)
    .join('&');
  return `/selectable/${encodeURIComponent(type)}${query === '' ? '' : `?${query}`}`;
}

export function createSelectableObjectsClient(fetch: FetchImplementation): SelectableObjectsClient {
  const page = (
    type: string,
    parameters: Readonly<Record<string, string | undefined>>,
    init: ApiRequestInit | undefined,
  ): Promise<SelectablePage> =>
    parsedAnswer(fetch(path(type, parameters), init), isSelectablePage, 'selectable objects');
  return {
    selectableObjects: (type, { search, cursor }, init) =>
      page(type, { search: search?.trim(), cursor }, init),
    chosenObjects: async (type, ids, init) => {
      const names = new Map<string, string>();
      let cursor: string | undefined;
      let hasMore = ids.length > 0;
      while (hasMore) {
        const answer = await page(type, { ids: ids.join(','), cursor }, init);
        const before = names.size;
        for (const { id, name } of answer.items) names.set(id, name);
        cursor = answer.nextCursor ?? undefined;
        hasMore = cursor !== undefined && names.size > before;
      }
      return ids.map((id) => ({ id, name: names.get(id) }));
    },
  };
}
