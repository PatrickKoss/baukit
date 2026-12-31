import { cleanupCaches, type CacheCleanupPorts } from './cache-cleanup.js';
import { mayStore, type FetchLikeResponse } from './response-storage.js';

/** The files of one build, as a build step writes them into the worker. */
export interface BuildFiles {
  /** Changes with every build whose files or start page differ. */
  readonly id: string;
  /** Paths with a content hash in their name, also of chunks that no page has asked for yet. */
  readonly files: readonly string[];
}

export interface BuildCacheResponse extends FetchLikeResponse {
  readonly ok: boolean;
}

export interface BuildCachePorts<TResponse extends BuildCacheResponse> extends CacheCleanupPorts {
  readonly fetch: (address: string, init: { readonly cache: 'no-cache' }) => Promise<TResponse>;
  /** Looks into all caches, so an update copies the files that did not change. */
  readonly matchCache: (address: string) => Promise<TResponse | undefined>;
  readonly storeFile: (cacheName: string, address: string, response: TResponse) => Promise<void>;
  /** Takes over pages without a worker: `() => self.clients.claim()`. */
  readonly claimPages: () => Promise<void>;
}

export interface BuildCacheOptions<TResponse extends BuildCacheResponse> {
  /** How the names of all build caches of the app start. No other cache may start like this. */
  readonly namePrefix: string;
  readonly build: BuildFiles;
  /** Paths without a content hash that the app needs offline, such as `/index.html`. The server must not redirect them. */
  readonly pages: readonly string[];
  readonly ports: BuildCachePorts<TResponse>;
}

/** The part of a service worker's `ExtendableEvent` that the listeners use. */
export interface BuildCacheEvent {
  waitUntil(work: Promise<unknown>): void;
}

export interface BuildCache {
  /** The cache of this build. `putCache` of the fetch listener writes here too. */
  readonly name: string;
  readonly onInstall: (event: BuildCacheEvent) => void;
  readonly onActivate: (event: BuildCacheEvent) => void;
}

function isHtml(response: FetchLikeResponse): boolean {
  return (response.headers.get('content-type') ?? '').toLowerCase().startsWith('text/html');
}

/**
 * Keeps every file of a build until no page of that build is open. `onInstall` stores all files and
 * fails when one is missing, so the worker before it stays. `onActivate` deletes the caches of other
 * builds. Do not call `skipWaiting`: the browser activates a waiting worker once no page uses the one
 * before it, and only then does no page need the old files.
 */
export function createBuildCache<TResponse extends BuildCacheResponse>(
  options: BuildCacheOptions<TResponse>,
): BuildCache {
  const { namePrefix, build, pages, ports } = options;
  const name = `${namePrefix}${build.id}`;

  const load = async (address: string): Promise<TResponse> => {
    const response = await ports.fetch(address, { cache: 'no-cache' });
    if (!response.ok) {
      throw new Error(`The server does not have ${address}`);
    }
    if (!mayStore(response, 'named')) {
      throw new Error(`The answer for ${address} was redirected or may not be stored`);
    }
    return response;
  };
  const loadFile = async (address: string): Promise<TResponse> => {
    const response = await load(address);
    if (isHtml(response)) {
      throw new Error(`The server answers ${address} with a page`);
    }
    return response;
  };
  const storeFile = async (address: string): Promise<void> => {
    const response = (await ports.matchCache(address)) ?? (await loadFile(address));
    await ports.storeFile(name, address, response);
  };
  const storePage = async (address: string): Promise<void> => {
    await ports.storeFile(name, address, await load(address));
  };
  const activate = async (): Promise<void> => {
    await cleanupCaches({
      ports,
      shouldDelete: (other) => other.startsWith(namePrefix) && other !== name,
    });
    await ports.claimPages();
  };

  return {
    name,
    onInstall: (event) => {
      event.waitUntil(Promise.all([...build.files.map(storeFile), ...pages.map(storePage)]));
    },
    onActivate: (event) => {
      event.waitUntil(activate());
    },
  };
}
