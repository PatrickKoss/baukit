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

/**
 * Returns a function that turns an untrusted value into one of the listed routes, or `null`.
 * Patterns use Expo Router's file syntax: `[id]` is one path segment, a final `[...rest]` one or more.
 */
export function createRouteGuard<const Pattern extends `/${string}`>(
  patterns: readonly Pattern[],
): (value: unknown) => RouteOf<Pattern> | null {
  const routes = patterns.map(pathSegments);
  function isRoute(value: string): value is RouteOf<Pattern> {
    if (!LOCAL_LINK.test(value)) return false;
    const path = pathSegments(value.split(/[?#]/u, 1)[0] ?? '');
    return path.every(isSafeSegment) && routes.some((route) => matchesPattern(route, path));
  }
  return (value) => (typeof value === 'string' && isRoute(value) ? value : null);
}
