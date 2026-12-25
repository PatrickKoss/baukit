import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { CACHE_STRATEGIES, type CacheStrategyRequest } from './cache-strategy.js';
import {
  createLoadedFilesListener,
  type LoadedFilesListenerOptions,
} from './loaded-files-listener.js';
import { reportLoadedFiles } from './report-loaded-files.js';

const APP_ORIGIN = 'https://app.example.com';
const RESOURCE_LIMIT = 250;
const LONGEST_ADDRESS = 2_048;

interface Answer {
  readonly from: string;
  readonly headers: Headers;
}

type Options = Partial<
  Omit<LoadedFilesListenerOptions<CacheStrategyRequest, Answer>, 'newRequest'>
>;

function answer(from: string, cacheControl = ''): Answer {
  return { from, headers: new Headers({ 'Cache-Control': cacheControl }) };
}

function appFile(path: string): string {
  return `${APP_ORIGIN}${path}`;
}

/** A worker over one cache. `answers` names the answers that differ from a public one. */
function worker(options: Options = {}, stored: readonly string[] = []) {
  const cache = new Map(stored.map((path) => [appFile(path), answer('cache')]));
  const strategies: string[] = [];
  const network = vi.fn((request: CacheStrategyRequest) =>
    Promise.resolve(answer(`network ${request.url}`)),
  );
  const claimPages = vi.fn(() => Promise.resolve());
  const listener = createLoadedFilesListener<CacheStrategyRequest, Answer>({
    appOrigin: APP_ORIGIN,
    newRequest: (url) => ({ url }),
    claimPages,
    ports: {
      fetch: network,
      matchCache: (request) =>
        Promise.resolve(cache.get(typeof request === 'string' ? request : request.url)),
      putCache: (strategy, request, response) => {
        strategies.push(strategy);
        cache.set(request.url, response);
        return Promise.resolve();
      },
      isCacheable: () => true,
      cloneResponse: () => {
        throw new Error('nobody else reads the answer');
      },
    },
    ...options,
  });
  const receive = async (data: unknown): Promise<void> => {
    const work: Promise<unknown>[] = [];
    listener({ data, waitUntil: (promise) => void work.push(promise) });
    await Promise.all(work);
  };
  const paths = () => [...cache.keys()].map((url) => url.replace(APP_ORIGIN, ''));
  return { cache, claimPages, network, paths, receive, strategies };
}

function resourceEntries(names: readonly string[]) {
  return { getEntries: () => names.map((name) => ({ name })) };
}

/** A page whose loads reach the reports through `load`, and the messages its worker received. */
function page({ isControlled = false } = {}) {
  const messages: unknown[] = [];
  const observers = new Set<(names: readonly string[]) => void>();
  const observe = vi.fn();
  const active = {
    scriptURL: appFile('/sw.js'),
    postMessage: (message: unknown) => void messages.push(message),
  };
  let register: (registration: { active: typeof active }) => void = () => undefined;
  const ready = new Promise<{ active: typeof active }>((resolve) => {
    register = resolve;
  });
  vi.stubGlobal('location', new URL(`${APP_ORIGIN}/second`));
  vi.stubGlobal('navigator', {
    serviceWorker: { ready, controller: isControlled ? active : null },
  });
  vi.stubGlobal(
    'PerformanceObserver',
    class {
      readonly #notify: (names: readonly string[]) => void;
      constructor(callback: (list: ReturnType<typeof resourceEntries>) => void) {
        this.#notify = (names) => {
          callback(resourceEntries(names));
        };
      }
      observe(options: unknown): void {
        observe(options);
        observers.add(this.#notify);
      }
      disconnect(): void {
        observers.delete(this.#notify);
      }
    },
  );
  const install = async (): Promise<void> => {
    register({ active });
    await ready;
  };
  const load = (...names: string[]): void => {
    for (const notify of observers) notify(names);
  };
  return { install, load, messages, observe };
}

async function messageOf(...names: string[]): Promise<unknown> {
  const { install, load, messages } = page({ isControlled: true });
  reportLoadedFiles();
  await install();
  load(...names);
  return messages[0];
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('the reports of a page', () => {
  it('ask for control when no worker has it, before any file loads', async () => {
    const { install, messages } = page();
    reportLoadedFiles();
    await install();
    const { claimPages, receive } = worker();

    await receive(messages[0]);

    expect(messages).toHaveLength(1);
    expect(claimPages).toHaveBeenCalledOnce();
  });

  it('wait for a registered worker and include the files from before', async () => {
    const { install, observe } = page();
    reportLoadedFiles();
    expect(observe).not.toHaveBeenCalled();

    await install();

    expect(observe).toHaveBeenCalledWith({ type: 'resource', buffered: true });
  });

  it('name each file of the app once', async () => {
    const { install, load, messages } = page({ isControlled: true });
    reportLoadedFiles();
    await install();
    load(appFile('/a.js'), appFile('/a.js'), 'https://cdn.example.com/b.js');
    load(appFile('/a.js'));
    load(appFile('/c.js'));

    expect(messages).toEqual([
      expect.objectContaining({ addresses: [appFile('/a.js')] }),
      expect.objectContaining({ addresses: [appFile('/c.js')] }),
    ]);
  });

  it('leave out an address that the worker refuses', async () => {
    const root = appFile('/');
    const longest = root + 'a'.repeat(LONGEST_ADDRESS - root.length);

    expect(
      await messageOf(
        appFile('/a.js?token=secret'),
        appFile('/a.js#secret'),
        `${longest}a`,
        longest,
      ),
    ).toEqual(expect.objectContaining({ addresses: [longest] }));
  });

  it('leave out the script of the worker, which WebKit names as a loaded file', async () => {
    expect(await messageOf(appFile('/sw.js'), appFile('/a.js'))).toEqual(
      expect.objectContaining({ addresses: [appFile('/a.js')] }),
    );
  });

  it('split a long list into messages that the worker accepts', async () => {
    const { install, load, messages } = page({ isControlled: true });
    const files = Array.from({ length: RESOURCE_LIMIT + 1 }, (_, index) => `/${String(index)}.js`);
    reportLoadedFiles();
    await install();
    load(...files.map(appFile));
    const { paths, receive } = worker();

    for (const message of messages) await receive(message);

    expect(messages).toHaveLength(2);
    expect(paths()).toEqual(files);
  });

  it('end when the page asks for it', async () => {
    const { install, load, messages } = page({ isControlled: true });
    const stop = reportLoadedFiles();
    await install();
    stop();
    load(appFile('/a.js'));

    expect(messages).toEqual([]);
  });

  it('do not start when the page ended them before the worker was ready', async () => {
    const { install, messages, observe } = page();
    reportLoadedFiles()();
    await install();

    expect(messages).toEqual([]);
    expect(observe).not.toHaveBeenCalled();
  });

  it('do nothing in a runtime without service workers', () => {
    vi.stubGlobal('navigator', {});

    expect(() => {
      reportLoadedFiles()();
    }).not.toThrow();
  });
});

describe('the worker that gets a report', () => {
  let report: (...paths: string[]) => Promise<unknown>;

  beforeEach(() => {
    report = async (...paths) => {
      const message = await messageOf(appFile('/placeholder.js'));
      return { ...(message as object), addresses: paths.map(appFile) };
    };
  });

  it('stores the missing files and leaves the stored ones alone', async () => {
    const { cache, network, receive, strategies } = worker({}, ['/a.js']);

    await receive(await report('/a.js', '/b.js'));

    expect(network).toHaveBeenCalledOnce();
    expect(cache.get(appFile('/a.js'))?.from).toBe('cache');
    expect(cache.get(appFile('/b.js'))?.from).toBe(`network ${appFile('/b.js')}`);
    expect(strategies).toEqual([CACHE_STRATEGIES.cacheFirst]);
  });

  it('stores a listed path also with no-store, and no other answer that forbids it', async () => {
    const ports = { fetch: () => Promise.resolve(answer('network', 'no-store')) };
    const { paths, receive } = worker({ storedPaths: ['/config'] });
    const strict = worker({ storedPaths: ['/config'] });
    strict.network.mockImplementation(ports.fetch);

    await receive(await report('/config', '/a.js'));
    await strict.receive(await report('/config', '/a.js'));

    expect(paths()).toEqual(['/config', '/a.js']);
    expect(strict.paths()).toEqual(['/config']);
  });

  it.each([
    ['an API read', '/api/v1/me'],
    ['a file below the API', '/api/v1/photo.png'],
    ['a page', '/invite/one-time-code'],
    ['a session route', '/auth/session/state.json'],
    ['a path that is never cached', '/sync/delta.json'],
    ['a query', '/a.js?token=secret'],
    ['an empty query', '/a.js?'],
    ['a fragment', '/a.js#secret'],
  ])('does not fetch %s', async (_name, path) => {
    const { claimPages, network, receive } = worker({
      apiStrategy: CACHE_STRATEGIES.networkFirst,
      defaultStrategy: CACHE_STRATEGIES.staleWhileRevalidate,
      navigationFallback: '/index.html',
      neverCachedPathPrefixes: ['/sync'],
    });

    await receive(await report(path));

    expect(network).not.toHaveBeenCalled();
    expect(claimPages).toHaveBeenCalledOnce();
  });

  it.each([
    'https://evil.example.com/a.js',
    'https://cdn.example.com/a.js',
    'https://user:secret@app.example.com/a.js',
    'data:text/javascript,1',
    '/a.js',
    '',
  ])('does not fetch the address "%s"', async (address) => {
    const { network, receive } = worker({ cachedOrigins: ['https://cdn.example.com'] });

    await receive({ ...((await report()) as object), addresses: [address] });

    expect(network).not.toHaveBeenCalled();
  });

  it('does not fetch a static file that the product leaves to the browser', async () => {
    const { network, receive } = worker({ staticStrategy: CACHE_STRATEGIES.browser });

    await receive(await report('/a.js'));

    expect(network).not.toHaveBeenCalled();
  });

  it.each([
    ['null', () => null],
    ['a text', () => 'skip-waiting'],
    ['another type', (message: object) => ({ ...message, type: 'skip-waiting' })],
    ['no list', (message: object) => ({ ...message, addresses: { length: 1 } })],
    ['another entry', (message: object) => ({ ...message, addresses: [appFile('/a.js'), 7] })],
    [
      'too many entries',
      (message: object) => ({
        ...message,
        addresses: Array.from({ length: RESOURCE_LIMIT + 1 }, () => appFile('/a.js')),
      }),
    ],
    [
      'a long address',
      (message: object) => ({
        ...message,
        addresses: [appFile('/a.js'), appFile(`/${'a'.repeat(LONGEST_ADDRESS)}.js`)],
      }),
    ],
  ])('ignores a message with %s', async (_name, change) => {
    const { claimPages, network, receive } = worker();

    await receive(change((await report('/a.js')) as object));

    expect(claimPages).not.toHaveBeenCalled();
    expect(network).not.toHaveBeenCalled();
  });

  it('reports a failure and still stores the other files', async () => {
    const offline = new Error('offline');
    const notActive = new Error('not active');
    const onRevalidateError = vi.fn();
    const { network, paths, receive } = worker({
      onRevalidateError,
      claimPages: () => Promise.reject(notActive),
    });
    network.mockRejectedValueOnce(offline);

    await receive(await report('/a.js', '/b.js'));

    expect(paths()).toEqual(['/b.js']);
    expect(onRevalidateError.mock.calls).toEqual(expect.arrayContaining([[offline], [notActive]]));
  });

  it('needs no error handler', async () => {
    const { network, paths, receive } = worker();
    network.mockRejectedValueOnce(new Error('offline'));

    await receive(await report('/a.js'));

    expect(paths()).toEqual([]);
  });
});
