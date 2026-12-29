import { beforeEach, describe, expect, it } from 'vitest';

import { type BuildCache, type BuildFiles, createBuildCache } from './build-cache.js';

interface Answer {
  readonly ok: boolean;
  readonly body: string;
  readonly headers: Headers;
  readonly redirected?: boolean;
}

const ONE: BuildFiles = { id: 'one', files: ['/assets/app-1.js', '/assets/shared.js'] };
const TWO: BuildFiles = { id: 'two', files: ['/assets/app-2.js', '/assets/shared.js'] };

const script = (body: string): Answer => ({
  ok: true,
  body,
  headers: new Headers({ 'Content-Type': 'text/javascript' }),
});
const page = (body: string): Answer => ({
  ok: true,
  body,
  headers: new Headers({ 'Content-Type': 'text/html; charset=utf-8' }),
});

let server: Map<string, Answer>;
let caches: Map<string, Map<string, string>>;
let fetched: string[];
let claims: number;

function buildCache(build: BuildFiles): BuildCache {
  return createBuildCache<Answer>({
    namePrefix: 'notes-build-',
    build,
    pages: ['/index.html'],
    ports: {
      fetch: (address) => {
        fetched.push(address);
        return Promise.resolve(server.get(address) ?? { ...script(''), ok: false });
      },
      matchCache: (address) => {
        const stored = [...caches.values()].find((files) => files.has(address))?.get(address);
        return Promise.resolve(stored === undefined ? undefined : script(stored));
      },
      storeFile: (cacheName, address, { body }) => {
        caches.set(
          cacheName,
          (caches.get(cacheName) ?? new Map<string, string>()).set(address, body),
        );
        return Promise.resolve();
      },
      listCacheNames: () => Promise.resolve([...caches.keys()]),
      deleteCache: (cacheName) => Promise.resolve(caches.delete(cacheName)),
      claimPages: () => {
        claims += 1;
        return Promise.resolve();
      },
    },
  });
}

async function run(listener: BuildCache['onInstall']): Promise<void> {
  const works: Promise<unknown>[] = [];
  listener({
    waitUntil: (work) => {
      works.push(work);
    },
  });
  await Promise.all(works);
}

function deploy(build: BuildFiles): void {
  server = new Map([
    ...build.files.map((file): [string, Answer] => [file, script(`${build.id} ${file}`)]),
    ['/index.html', page(`page ${build.id}`)],
  ]);
}

beforeEach(async () => {
  caches = new Map([['notes-media', new Map([['/song', 'song']])]]);
  claims = 0;
  fetched = [];
  deploy(ONE);
  const one = buildCache(ONE);
  await run(one.onInstall);
  await run(one.onActivate);
  fetched = [];
});

describe('createBuildCache', () => {
  it('stores every file of the build and its pages', () => {
    expect(Object.fromEntries(caches.get('notes-build-one') ?? [])).toEqual({
      '/assets/app-1.js': 'one /assets/app-1.js',
      '/assets/shared.js': 'one /assets/shared.js',
      '/index.html': 'page one',
    });
  });

  it('keeps the files of the old build while its pages can still be open', async () => {
    deploy(TWO);

    await run(buildCache(TWO).onInstall);

    expect([...caches.keys()]).toEqual(['notes-media', 'notes-build-one', 'notes-build-two']);
    expect(caches.get('notes-build-one')?.get('/index.html')).toBe('page one');
  });

  it('fetches only the pages and the changed files of an update', async () => {
    deploy(TWO);

    await run(buildCache(TWO).onInstall);

    expect(fetched.sort()).toEqual(['/assets/app-2.js', '/index.html']);
    expect(caches.get('notes-build-two')?.get('/index.html')).toBe('page two');
    expect(caches.get('notes-build-two')?.get('/assets/shared.js')).toBe('one /assets/shared.js');
  });

  it('deletes the caches of other builds and takes over the pages when it activates', async () => {
    deploy(TWO);
    const two = buildCache(TWO);
    await run(two.onInstall);
    claims = 0;

    await run(two.onActivate);

    expect([...caches.keys()]).toEqual(['notes-media', two.name]);
    expect(claims).toBe(1);
  });

  it.each([
    ['is missing', undefined],
    ['is the start page', page('page two')],
  ])('does not install when a file %s', async (_case, answer) => {
    deploy(TWO);
    server.delete('/assets/app-2.js');
    if (answer !== undefined) server.set('/assets/app-2.js', answer);

    await expect(run(buildCache(TWO).onInstall)).rejects.toThrow('/assets/app-2.js');

    expect(caches.get('notes-build-one')?.size).toBe(3);
  });

  it('names the redirect when the server redirects a page', async () => {
    deploy(TWO);
    server.set('/index.html', { ...page('page two'), redirected: true });

    await expect(run(buildCache(TWO).onInstall)).rejects.toThrow(
      'The answer for /index.html was redirected or may not be stored',
    );
  });
});
