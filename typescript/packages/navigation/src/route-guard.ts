type RoutePath<Pattern extends string> = Pattern extends `${infer Start}[${string}]${infer End}`
  ? `${Start}${string}${RoutePath<End>}`
  : Pattern;

/** The links a route pattern accepts. `/items/[id]` accepts `/items/42` and `/items/42?tab=notes`. */
export type RouteOf<Pattern extends string> =
  RoutePath<Pattern> extends infer Path extends string
    ? Path | `${Path}?${string}` | `${Path}#${string}`
    : never;

// RFC 3986 characters. Leaves out backslashes, whitespace, control characters and raw brackets.
const LOCAL_LINK = /^\/(?!\/)[\w\-.~!$&'()*+,;=:@%/?#]*$/u;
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

function matchesPattern(pattern: readonly string[], path: readonly string[]): boolean {
  const last = pattern.at(-1);
  const fixed = last?.startsWith('[...') === true ? pattern.slice(0, -1) : pattern;
  if (fixed === pattern ? path.length !== pattern.length : path.length < pattern.length) {
    return false;
  }
  return fixed.every((segment, index) => segment.startsWith('[') || segment === path[index]);
}

/** The query parameters that a link keeps, by route pattern. A pattern without an entry keeps none. */
export type RouteQuery<Pattern extends string> = Readonly<
  Partial<Record<Pattern, readonly string[]>>
>;

export interface RouteGuardOptions<Pattern extends string> {
  /**
   * Drops the fragment and every query parameter that the route does not name here. Name only
   * parameters that are no secret when the result is stored.
   */
  readonly keepQuery?: RouteQuery<Pattern>;
}

/** ASCII characters that browsers leave in a query although RFC 3986 does not allow them there. */
const RAW_QUERY_CHARACTER = /["<>[\\\]^`{|}]/gu;

function keepParameters(query: string, names: readonly string[]): string {
  const kept = query.split('&').filter((parameter) => {
    const [name] = new URLSearchParams(parameter).keys();
    return name !== undefined && names.includes(name);
  });
  return kept.length === 0
    ? ''
    : `?${kept.join('&').replace(RAW_QUERY_CHARACTER, encodeURIComponent)}`;
}

/**
 * Returns a function that turns an untrusted value into one of the listed routes, or `null`.
 * Patterns use Expo Router's file syntax: `[id]` is one path segment, a final `[...rest]` one or more.
 * When a path matches several patterns, `keepQuery` applies to the one without a placeholder, else
 * to the first.
 */
export function createRouteGuard<const Pattern extends `/${string}`>(
  patterns: readonly Pattern[],
  { keepQuery }: RouteGuardOptions<NoInfer<Pattern>> = {},
): (value: unknown) => RouteOf<Pattern> | null {
  const routes = patterns.map((pattern) => ({ pattern, segments: pathSegments(pattern) }));
  function patternOf(path: string): Pattern | undefined {
    const segments = pathSegments(path);
    if (!LOCAL_LINK.test(path) || !segments.every(isSafeSegment)) return undefined;
    const matching = routes.filter((route) => matchesPattern(route.segments, segments));
    return (matching.find(({ pattern }) => pattern === path) ?? matching[0])?.pattern;
  }
  function isRoute(value: string): value is RouteOf<Pattern> {
    return LOCAL_LINK.test(value) && patternOf(value.split(/[?#]/u, 1)[0] ?? '') !== undefined;
  }
  function withKeptQuery(value: string, names: RouteQuery<Pattern>): string {
    const [link = ''] = value.split('#', 1);
    const [path = ''] = link.split('?', 1);
    const pattern = patternOf(path);
    const kept = pattern === undefined ? undefined : names[pattern];
    return `${path}${keepParameters(link.slice(path.length + 1), kept ?? [])}`;
  }
  return (value) => {
    if (typeof value !== 'string') return null;
    const link = keepQuery === undefined ? value : withKeptQuery(value, keepQuery);
    return isRoute(link) ? link : null;
  };
}
