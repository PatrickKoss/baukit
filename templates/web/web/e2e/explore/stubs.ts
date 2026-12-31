import type { IncomingHttpHeaders } from 'node:http';

import { qaConfig, type QaApiStub, type QaConfig, type QaRoute } from '../qa.config.ts';

/** Answers a call that `qa.config.ts` has no stub for. `everyApiCallHasAStub` looks for it. */
export const MISSING_STUB_STATUS = 501;

const REGEXP_SYNTAX = /[\\^$.*+?()[\]{}|]/g;

function globSource(glob: string): string {
  return glob.replace(/\{([^{}]*)\}|\*\*|[\\^$.*+?()[\]{}|]/g, (token, group?: string) => {
    if (group !== undefined) return `(?:${group.split(',').map(globSource).join('|')})`;
    if (token === '**') return '.*';
    return token === '*' ? '[^/]*' : token.replace(REGEXP_SYNTAX, '\\$&');
  });
}

/** A service worker fetches a page with the same `Sec-Fetch-Dest` as an API call. */
export function isApiCall(headers: IncomingHttpHeaders): boolean {
  return headers['sec-fetch-dest'] === 'empty' && headers.accept?.includes('text/html') !== true;
}

/** Returns whether `stub` answers a request with HTTP `method`. */
export function stubMatchesMethod(
  stub: Pick<QaApiStub, 'method'>,
  method: string | undefined,
): boolean {
  return stub.method === undefined || method?.toUpperCase() === stub.method;
}

/** The first stub whose glob and method match the request the way `page.route` matches it. */
export function findStub(
  url: string,
  stubs: readonly QaApiStub[],
  method?: string,
): QaApiStub | undefined {
  return stubs.find(
    (stub) => stubMatchesMethod(stub, method) && new RegExp(`^${globSource(stub.url)}$`).test(url),
  );
}

type StubSources = Pick<QaConfig, 'apiStubs' | 'authentication'> &
  Record<'routes' | 'routeStates' | 'overlays' | 'submits', readonly Pick<QaRoute, 'apiStubs'>[]>;

/**
 * Every stub of the browser specs in the order `findStub` tries them. Like with `page.route`, the
 * last stub of a list wins. A stub of one route answers only a path that no shared stub answers.
 */
export function stubsInMatchOrder(config: StubSources): QaApiStub[] {
  const { routes, routeStates, overlays, submits } = config;
  return [
    ...[...routeStates, ...routes, ...overlays, ...submits].flatMap(
      ({ apiStubs }) => apiStubs ?? [],
    ),
    ...config.apiStubs,
    ...(config.authentication?.apiStubs ?? []),
  ].reverse();
}

export const EXPLORE_STUBS: readonly QaApiStub[] = stubsInMatchOrder(qaConfig);
