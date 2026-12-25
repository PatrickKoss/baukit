importScripts('/baukit-pwa-worker.js');

const START_PAGE = '/index.html';
const CACHE = 'app-v1';

self.addEventListener('install', (event) => {
  const store = async () => (await caches.open(CACHE)).add(START_PAGE);
  event.waitUntil(store().then(() => self.skipWaiting()));
});
self.addEventListener('activate', (event) => {
  event.waitUntil(self.clients.claim());
});
const options = {
  appOrigin: self.location.origin,
  navigationFallback: START_PAGE,
  navigationTimeoutFallback: START_PAGE,
  ports: {
    fetch: (request, init) => fetch(request, init),
    matchCache: (request) => caches.match(request),
    putCache: async (_strategy, request, response) =>
      (await caches.open(CACHE)).put(request, response),
    isCacheable: (response) => response.ok,
    cloneResponse: (response) => response.clone(),
  },
};
self.addEventListener('fetch', BaukitPwa.createFetchListener(options));
self.addEventListener(
  'message',
  BaukitPwa.createLoadedFilesListener({
    ...options,
    newRequest: (address) => new Request(address),
    claimPages: () => self.clients.claim(),
  }),
);
