import type { HeldPage, HeldParams } from './held-params.js';
import {
  createRouteMatcher,
  keepParameters,
  LOCAL_LINK,
  type RouteQuery,
  type RouteStorage,
  type StorageDecisions,
} from './route-guard.js';

type NamesOf<Query, Pattern> = Pattern extends keyof Query
  ? NonNullable<Query[Pattern]> extends readonly (infer Name)[]
    ? Name
    : never
  : never;

type NoQuery<Pattern extends string> = Readonly<Partial<Record<Pattern, readonly never[]>>>;

/** `never` for a pattern that names a parameter in both lists, which makes the call a type error. */
type NotKept<Secrets, Keep> = {
  readonly [Pattern in keyof Secrets]:
    | Extract<NamesOf<Secrets, Pattern>, NamesOf<Keep, Pattern>>
    | Extract<NamesOf<Keep, Pattern>, NamesOf<Secrets, Pattern>> extends never
    ? unknown
    : never;
};

export interface HeldRouteOptions<
  Pattern extends string,
  Keep extends RouteQuery<Pattern>,
  Secrets extends RouteQuery<Pattern>,
> {
  readonly storage: RouteStorage<Pattern>;
  /** The query parameters that stay in the address. Declare the lists `as const`. */
  readonly keepQuery?: Keep;
  /** The query parameters that hold a secret. A name in both lists is a type error. */
  readonly secretQuery?: Secrets & NotKept<Secrets, Keep>;
}

function pick<Pattern extends string>(
  query: string,
  names: RouteQuery<Pattern> | undefined,
  pattern: Pattern,
): string {
  return keepParameters(query, names?.[pattern] ?? []);
}

function pathParams(pattern: string, path: string): HeldParams {
  const values = path.split('/').map((segment) => decodeURIComponent(segment));
  return Object.fromEntries(
    pattern.split('/').flatMap((segment, index) => {
      if (segment.startsWith('[...'))
        return [[segment.slice(4, -1), values.slice(index).join('/')]];
      return segment.startsWith('[') ? [[segment.slice(1, -1), values[index] ?? '']] : [];
    }),
  );
}

/**
 * Returns a function that reads an untrusted link and returns the page when it holds a secret that
 * the app may carry through a sign-in, else `null`. That is a `memory` route with `opensAt`, or a
 * route with a parameter that `secretQuery` names. It drops the fragment and every other parameter.
 *
 * Pass both the link that the person opened and the one that comes back after the sign-in through it.
 */
export function createHeldRouteGuard<
  const Pattern extends `/${string}`,
  const Keep extends RouteQuery<Pattern> = NoQuery<Pattern>,
  const Secrets extends RouteQuery<Pattern> = NoQuery<Pattern>,
>(
  patterns: readonly Pattern[],
  options: HeldRouteOptions<NoInfer<Pattern>, Keep, Secrets>,
): (value: unknown) => HeldPage<Pattern> | null {
  const { matching, mayStore, patternOf } = createRouteMatcher(patterns);
  const storage: StorageDecisions = options.storage;
  const keepQuery: RouteQuery<Pattern> | undefined = options.keepQuery;
  const secretQuery: RouteQuery<Pattern> | undefined = options.secretQuery;
  function opensAtOf(pattern: Pattern): string | undefined {
    const decision = storage[pattern];
    return typeof decision === 'object' ? decision.opensAt : undefined;
  }
  function heldPattern(path: string): Pattern | undefined {
    const pattern = patternOf(path);
    if (pattern === path) return pattern;
    return matching(path).find((found) => opensAtOf(found) !== undefined) ?? pattern;
  }
  return (value) => {
    if (typeof value !== 'string') return null;
    const [link = ''] = value.split('#', 1);
    const [path = ''] = link.split('?', 1);
    const pattern = heldPattern(path);
    if (pattern === undefined) return null;
    const opensAt = opensAtOf(pattern);
    if (opensAt === undefined && !mayStore(path, storage)) return null;
    const query = link.slice(path.length + 1);
    const secrets = pick(query, secretQuery, pattern);
    if (opensAt === undefined && secrets === '') return null;
    const kept = pick(query, keepQuery, pattern);
    const route = `${path}${kept}${kept === '' ? secrets : secrets.replace('?', '&')}`;
    if (!LOCAL_LINK.test(route)) return null;
    return {
      pattern,
      route,
      opensAt: `${opensAt ?? path}${kept}`,
      params: {
        ...pathParams(pattern, path),
        ...Object.fromEntries(new URLSearchParams(secrets)),
      },
    };
  };
}
