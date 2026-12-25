import {
  loadedFilesMessage,
  MAX_ADDRESS_LENGTH,
  MAX_ADDRESSES_PER_MESSAGE,
} from './loaded-files-message.js';

function isReportable(address: string): boolean {
  const { href, origin, pathname } = new URL(address);
  return (
    origin === globalThis.location.origin &&
    href === `${origin}${pathname}` &&
    href.length <= MAX_ADDRESS_LENGTH
  );
}

/**
 * Tells the active service worker which files of its own origin this page loaded, so that a worker
 * with `createLoadedFilesListener` stores the missing ones and takes over the page. Call it once
 * when the page starts. It does nothing without a registered worker, and it leaves out an address
 * with a query. Returns a function that ends the reports.
 */
export function reportLoadedFiles(): () => void {
  if (!('serviceWorker' in navigator)) {
    return () => undefined;
  }
  const { serviceWorker } = navigator;
  const reported = new Set<string>();
  let isStopped = false;
  let observer: PerformanceObserver | undefined;

  void serviceWorker.ready.then((registration) => {
    if (isStopped) return;
    const send = (addresses: readonly string[]): void => {
      registration.active?.postMessage(loadedFilesMessage(addresses));
    };
    if (serviceWorker.controller === null) {
      send([]);
    }
    observer = new PerformanceObserver((list) => {
      const loaded = new Set(list.getEntries().map(({ name }) => name));
      const added = [...loaded].filter(
        (name) =>
          !reported.has(name) && name !== registration.active?.scriptURL && isReportable(name),
      );
      for (let start = 0; start < added.length; start += MAX_ADDRESSES_PER_MESSAGE) {
        send(added.slice(start, start + MAX_ADDRESSES_PER_MESSAGE));
      }
      for (const name of added) reported.add(name);
    });
    observer.observe({ type: 'resource', buffered: true });
  });

  return () => {
    isStopped = true;
    observer?.disconnect();
  };
}
