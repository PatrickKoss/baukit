type RoutePath<Pattern extends string> = Pattern extends `${infer Start}[${string}]${infer End}`
  ? `${Start}${string}${RoutePath<End>}`
  : Pattern;

/** The links a route pattern accepts. `/items/[id]` accepts `/items/42` and `/items/42?tab=notes`. */
export type RouteOf<Pattern extends string> =
  RoutePath<Pattern> extends infer Path extends string
    ? Path | `${Path}?${string}` | `${Path}#${string}`
    : never;

// RFC 3986 characters. Leaves out backslashes, whitespace, control characters and raw brackets.
export const LOCAL_LINK = /^\/(?!\/)[\w\-.~!$&'()*+,;=:@%/?#]*$/u;
const UNSAFE_SEGMENT = /^\.{0,2}$|[/\\%]/u;
const ENCODED_CONTROL = /%(?:[01][\da-f]|7f)/iu;

function isSafeSegment(segment: string): boolean {
  try {
    return !ENCODED_CONTROL.test(segment) && !UNSAFE_SEGMENT.test(decodeURIComponent(segment));
  } catch {
    return false;
  }
}

function pathSegments(path: string): readonly string[] {
  return path === '/' ? [] : path.slice(1).split('/');
}

type SameSegment = (segment: string, pathSegment: string) => boolean;

function isSameText(segment: string, pathSegment: string): boolean {
  return segment === pathSegment;
}

/** Expects a path segment that `isSafeSegment` accepted, because decoding another one can throw. */
function isSameWord(segment: string, pathSegment: string): boolean {
  return decodeURIComponent(pathSegment).toLowerCase() === segment.toLowerCase();
}

function matchesPattern(
  pattern: readonly string[],
  path: readonly string[],
  isSame: SameSegment,
): boolean {
  const last = pattern.at(-1);
  const fixed = last?.startsWith('[...') === true ? pattern.slice(0, -1) : pattern;
  if (fixed === pattern ? path.length !== pattern.length : path.length < pattern.length) {
    return false;
  }
  return fixed.every(
    (segment, index) => segment.startsWith('[') || isSame(segment, path[index] ?? ''),
  );
}

/** The query parameters that a link keeps, by route pattern. A pattern without an entry keeps none. */
export type RouteQuery<Pattern extends string> = Readonly<
  Partial<Record<Pattern, readonly string[]>>
>;

/** The patterns with a placeholder, such as `/invite/[token]`. */
type DynamicRoute<Pattern extends string> = Extract<Pattern, `${string}[${string}`>;

/** A `memory` route that the app opens after the sign-in at `opensAt`, an address without the secret. */
export interface OpensAt<Address extends string> {
  readonly memory: true;
  readonly opensAt: Address;
}

/**
 * Whether an app may store a route, for each pattern with a placeholder. `memory` is for a path that
 * holds a secret, such as the code of an invitation. With `opensAt` the page also opens after a
 * sign-in in the browser, see `createHeldRouteGuard`.
 */
export type RouteStorage<Pattern extends string> = Readonly<
  Record<
    DynamicRoute<Pattern>,
    'stored' | 'memory' | OpensAt<Exclude<Pattern, DynamicRoute<Pattern>>>
  > &
    Partial<Record<Exclude<Pattern, DynamicRoute<Pattern>>, never>>
>;

interface StoredRouteOptions<Pattern extends string> {
  /** The query parameters to keep. Name only parameters that are no secret. */
  readonly keepQuery?: RouteQuery<Pattern>;
  readonly storage: RouteStorage<Pattern>;
}

/** The options of a guard for routes that the app stores. */
export type RouteGuardOptions<Pattern extends string> = [DynamicRoute<Pattern>] extends [never]
  ? Partial<StoredRouteOptions<Pattern>>
  : StoredRouteOptions<Pattern>;

/** ASCII characters that browsers leave in a query although RFC 3986 does not allow them there. */
const RAW_QUERY_CHARACTER = /["<>[\\\]^`{|}]/gu;

export function keepParameters(query: string, names: readonly string[]): string {
  const kept = query.split('&').filter((parameter) => {
    const [name] = new URLSearchParams(parameter).keys();
    return name !== undefined && names.includes(name);
  });
  return kept.length === 0
    ? ''
    : `?${kept.join('&').replace(RAW_QUERY_CHARACTER, encodeURIComponent)}`;
}

/** The storage decisions as the guards read them. A pattern without an entry is not stored. */
export type StorageDecisions = Readonly<
  Partial<Record<string, 'stored' | 'memory' | OpensAt<string>>>
>;

export interface RouteMatcher<Pattern extends string> {
  /** The patterns that a path without a query matches, in the order of the list. */
  readonly matching: (path: string) => readonly Pattern[];
  readonly patternOf: (path: string) => Pattern | undefined;
  /** False when a pattern that is not `stored` matches, also in another case or encoding. */
  readonly mayStore: (path: string, storage: StorageDecisions) => boolean;
}

export function createRouteMatcher<Pattern extends string>(
  patterns: readonly Pattern[],
): RouteMatcher<Pattern> {
  const routes = patterns.map((pattern) => ({ pattern, segments: pathSegments(pattern) }));
  function matching(path: string, isSame: SameSegment): readonly Pattern[] {
    const segments = pathSegments(path);
    if (!LOCAL_LINK.test(path) || !segments.every(isSafeSegment)) return [];
    return routes
      .filter((route) => matchesPattern(route.segments, segments, isSame))
      .map(({ pattern }) => pattern);
  }
  function patternOf(path: string): Pattern | undefined {
    const found = matching(path, isSameText);
    return found.find((pattern) => pattern === path) ?? found[0];
  }
  return {
    matching: (path) => matching(path, isSameText),
    patternOf,
    mayStore: (path, storage) =>
      patternOf(path) === path ||
      matching(path, isSameWord).every((pattern) => storage[pattern] === 'stored'),
  };
}

/**
 * Returns a function that turns an untrusted value into one of the listed routes, or `null`.
 * Patterns use Expo Router's file syntax: `[id]` is one path segment, a final `[...rest]` one or more.
 * When a path matches several patterns, `keepQuery` applies to the one without a placeholder, else
 * to the first.
 *
 * With options the result is safe to store. The guard drops the fragment and each query parameter
 * that `keepQuery` does not name. It returns `null` for a path that matches a `memory` pattern, also
 * in another case or encoding and when a `stored` pattern matches too. Only a listed route without a
 * placeholder goes first, so `/invite/new` can be stored beside `/invite/[token]`.
 */
export function createRouteGuard<const Pattern extends `/${string}`>(
  patterns: readonly Pattern[],
  options?: RouteGuardOptions<NoInfer<Pattern>>,
): (value: unknown) => RouteOf<Pattern> | null {
  const { mayStore, patternOf } = createRouteMatcher(patterns);
  const storage: StorageDecisions = options?.storage ?? {};
  const names: RouteQuery<Pattern> | undefined = options?.keepQuery;
  function isRoute(value: string): value is RouteOf<Pattern> {
    return LOCAL_LINK.test(value) && patternOf(value.split(/[?#]/u, 1)[0] ?? '') !== undefined;
  }
  function toStoredLink(value: string): string | null {
    const [link = ''] = value.split('#', 1);
    const [path = ''] = link.split('?', 1);
    if (!mayStore(path, storage)) return null;
    const pattern = patternOf(path);
    const kept = pattern === undefined ? undefined : names?.[pattern];
    return `${path}${keepParameters(link.slice(path.length + 1), kept ?? [])}`;
  }
  return (value) => {
    if (typeof value !== 'string') return null;
    const link = options === undefined ? value : toStoredLink(value);
    return link !== null && isRoute(link) ? link : null;
  };
}
