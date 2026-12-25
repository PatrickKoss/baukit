export const CACHE_STRATEGIES = {
  /** The worker does not answer the request, so the browser sends it itself. */
  browser: 'browser',
  cacheFirst: 'cache-first',
  networkFirst: 'network-first',
  networkOnly: 'network-only',
  staleWhileRevalidate: 'stale-while-revalidate',
} as const;

export type CacheStrategy = (typeof CACHE_STRATEGIES)[keyof typeof CACHE_STRATEGIES];

export interface CacheStrategyRequest {
  readonly url: string;
  readonly method?: string;
  readonly mode?: string;
  readonly destination?: string;
  readonly headers?: { has(name: string): boolean };
}

export interface CacheStrategyOptions {
  readonly appOrigin: string;
  /** Other origins whose requests the worker answers. The browser sends all others itself. */
  readonly cachedOrigins?: readonly string[];
  /**
   * Exact paths of `appOrigin` that are network-first and stored for offline use, also when the
   * answer says `no-store` or `private`. An address with a query or a fragment never matches.
   */
  readonly storedPaths?: readonly string[];
  readonly apiPathPrefixes?: readonly string[];
  readonly neverCachedPathPrefixes?: readonly string[];
  /** The stored page that a navigation gets when the network fails. */
  readonly navigationFallback?: string;
  /**
   * The stored page that a navigation gets when the network has not answered within
   * `networkTimeoutMs`. Without it, or when it is not stored, the navigation waits.
   */
  readonly navigationTimeoutFallback?: string;
  readonly staticPathPrefixes?: readonly string[];
  readonly staticDestinations?: readonly string[];
  readonly staticExtensions?: readonly string[];
  readonly apiStrategy?: CacheStrategy;
  readonly staticStrategy?: CacheStrategy;
  readonly defaultStrategy?: CacheStrategy;
}

/**
 * Whether the cache may hold an entry under the address of the request. `none` neither reads nor
 * writes one, and `named` stores also an answer whose `Cache-Control` forbids it.
 */
export type CacheEntry = 'none' | 'if-allowed' | 'named';

export interface CacheStrategyDecision {
  readonly strategy: CacheStrategy;
  readonly entry: CacheEntry;
  readonly navigationFallback?: string;
  readonly navigationTimeoutFallback?: string;
}

/** Browser session routes: never cached, whatever the options say. */
export const ALWAYS_NETWORK_ONLY_PATH_PREFIXES: readonly string[] = ['/auth/session/'];

const DEFAULT_API_PATH_PREFIXES: readonly string[] = ['/api'];

const DEFAULT_STATIC_DESTINATIONS: readonly string[] = [
  'audio',
  'font',
  'image',
  'script',
  'style',
  'video',
  'worker',
];

const DEFAULT_STATIC_EXTENSIONS: readonly string[] = [
  'avif',
  'css',
  'gif',
  'ico',
  'jpeg',
  'jpg',
  'js',
  'json',
  'mjs',
  'mp3',
  'mp4',
  'ogg',
  'otf',
  'png',
  'svg',
  'ttf',
  'webmanifest',
  'webp',
  'woff',
  'woff2',
];

function matchesPathPrefix(pathname: string, prefix: string): boolean {
  if (prefix.length === 0) {
    return false;
  }
  const normalized = prefix.endsWith('/') ? prefix.slice(0, -1) : prefix;
  return pathname === normalized || pathname.startsWith(`${normalized}/`);
}

function matchesAnyPathPrefix(pathname: string, prefixes: readonly string[]): boolean {
  return prefixes.some((prefix) => matchesPathPrefix(pathname, prefix));
}

function hasStaticExtension(pathname: string, extensions: readonly string[]): boolean {
  const lastSegment = pathname.slice(pathname.lastIndexOf('/') + 1);
  const dotIndex = lastSegment.lastIndexOf('.');
  if (dotIndex <= 0) {
    return false;
  }
  const extension = lastSegment.slice(dotIndex + 1).toLowerCase();
  return extensions.includes(extension);
}

function startsWithAny(pathname: string, prefixes: readonly string[]): boolean {
  return prefixes.some((prefix) => prefix.length > 0 && pathname.startsWith(prefix));
}

function isStaticAsset(
  request: CacheStrategyRequest,
  pathname: string,
  options: CacheStrategyOptions,
): boolean {
  const {
    staticPathPrefixes = [],
    staticDestinations = DEFAULT_STATIC_DESTINATIONS,
    staticExtensions = DEFAULT_STATIC_EXTENSIONS,
  } = options;
  return (
    (request.destination !== undefined && staticDestinations.includes(request.destination)) ||
    hasStaticExtension(pathname, staticExtensions) ||
    startsWithAny(pathname, staticPathPrefixes)
  );
}

function isGetRequest(request: CacheStrategyRequest): boolean {
  return (request.method ?? 'GET').toUpperCase() === 'GET';
}

function isNeverCached(
  request: CacheStrategyRequest,
  pathname: string,
  neverCachedPathPrefixes: readonly string[],
): boolean {
  return (
    matchesAnyPathPrefix(pathname, ALWAYS_NETWORK_ONLY_PATH_PREFIXES) ||
    matchesAnyPathPrefix(pathname, neverCachedPathPrefixes) ||
    request.headers?.has('authorization') === true
  );
}

const LEFT_TO_BROWSER: CacheStrategyDecision = {
  strategy: CACHE_STRATEGIES.browser,
  entry: 'none',
};

const NETWORK_ONLY: CacheStrategyDecision = {
  strategy: CACHE_STRATEGIES.networkOnly,
  entry: 'none',
};

function storesAnswers(strategy: CacheStrategy): boolean {
  return strategy !== CACHE_STRATEGIES.browser && strategy !== CACHE_STRATEGIES.networkOnly;
}

function decideRead(url: URL, strategy: CacheStrategy): CacheStrategyDecision {
  if (url.search !== '' && storesAnswers(strategy)) {
    return LEFT_TO_BROWSER;
  }
  return { strategy, entry: 'if-allowed' };
}

function isStoredPath(url: URL, storedPaths: readonly string[]): boolean {
  return url.search === '' && url.hash === '' && storedPaths.includes(url.pathname);
}

type NavigationFallbacks = Pick<
  CacheStrategyOptions,
  'navigationFallback' | 'navigationTimeoutFallback'
>;

function navigationFallbacks(options: CacheStrategyOptions): NavigationFallbacks {
  const { navigationFallback, navigationTimeoutFallback } = options;
  return {
    ...(navigationFallback === undefined ? {} : { navigationFallback }),
    ...(navigationTimeoutFallback === undefined ? {} : { navigationTimeoutFallback }),
  };
}

function isNamedOrigin(url: URL, origins: readonly string[]): boolean {
  return origins.some((origin) => new URL(origin).origin === url.origin);
}

function isApiPath(url: URL, options: CacheStrategyOptions): boolean {
  return matchesAnyPathPrefix(url.pathname, options.apiPathPrefixes ?? DEFAULT_API_PATH_PREFIXES);
}

/** Decides for a GET request to the app or to a named origin that no rule keeps from the cache. */
function decideCacheable(
  request: CacheStrategyRequest,
  url: URL,
  sameOrigin: boolean,
  options: CacheStrategyOptions,
): CacheStrategyDecision {
  const isApi = isApiPath(url, options);
  const isPage = request.mode === 'navigate';
  const fallbacks = isPage && sameOrigin && !isApi ? navigationFallbacks(options) : {};

  if (sameOrigin && isStoredPath(url, options.storedPaths ?? [])) {
    return { strategy: CACHE_STRATEGIES.networkFirst, entry: 'named', ...fallbacks };
  }
  if (isPage) {
    return Object.keys(fallbacks).length === 0
      ? LEFT_TO_BROWSER
      : { strategy: CACHE_STRATEGIES.networkFirst, entry: 'none', ...fallbacks };
  }
  if (isApi) {
    return decideRead(url, options.apiStrategy ?? CACHE_STRATEGIES.browser);
  }
  if (isStaticAsset(request, url.pathname, options)) {
    return {
      strategy: options.staticStrategy ?? CACHE_STRATEGIES.cacheFirst,
      entry: 'if-allowed',
    };
  }
  return decideRead(url, options.defaultStrategy ?? CACHE_STRATEGIES.browser);
}

export function decideCacheStrategyDecision(
  request: CacheStrategyRequest,
  options: CacheStrategyOptions,
): CacheStrategyDecision {
  const { cachedOrigins = [], neverCachedPathPrefixes = [] } = options;
  const appOrigin = new URL(options.appOrigin).origin;
  const url = new URL(request.url, appOrigin);
  const sameOrigin = url.origin === appOrigin;

  if (!isGetRequest(request) || !(sameOrigin || isNamedOrigin(url, cachedOrigins))) {
    return LEFT_TO_BROWSER;
  }
  if (isNeverCached(request, url.pathname, neverCachedPathPrefixes)) {
    return NETWORK_ONLY;
  }
  return decideCacheable(request, url, sameOrigin, options);
}

function parseAddress(address: string): URL | undefined {
  try {
    return new URL(address);
  } catch {
    return undefined;
  }
}

/**
 * Decides for a file that a page names by its address alone. It allows only a static file of the app
 * outside `apiPathPrefixes` and an entry of `storedPaths`, and no address with a query, a fragment
 * or a user name. `undefined` means that the worker must not fetch it.
 */
export function decideReportedFile(
  address: string,
  options: CacheStrategyOptions,
): CacheStrategyDecision | undefined {
  const url = parseAddress(address);
  if (url?.origin !== new URL(options.appOrigin).origin) {
    return undefined;
  }
  if (url.href !== `${url.origin}${url.pathname}`) {
    return undefined;
  }
  const request = { url: url.href };
  const decision = decideCacheStrategyDecision(request, options);
  const isBuildFile = !isApiPath(url, options) && isStaticAsset(request, url.pathname, options);
  const isAllowed = decision.entry === 'named' || isBuildFile;
  return isAllowed && storesAnswers(decision.strategy) ? decision : undefined;
}

export function decideCacheStrategy(
  request: CacheStrategyRequest,
  options: CacheStrategyOptions,
): CacheStrategy {
  return decideCacheStrategyDecision(request, options).strategy;
}

export function createCacheStrategyDecider(
  options: CacheStrategyOptions,
): (request: CacheStrategyRequest) => CacheStrategy {
  return (request) => decideCacheStrategy(request, options);
}
