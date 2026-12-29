import { createServer, type ServerResponse } from 'node:http';

import type { Browser, BrowserType } from 'playwright';

export const SCRIPT = 'text/javascript';

export interface Answer {
  readonly type: string;
  readonly body: string;
  readonly cacheControl?: string;
}

export interface Site {
  readonly address: string;
  /** Decides what a path gets. `undefined` is a 404. */
  answer: (path: string) => Answer | undefined;
  readonly stop: () => Promise<void>;
}

export function send(response: ServerResponse, answer: Answer | undefined): void {
  if (answer === undefined) {
    response.writeHead(404, { 'Cache-Control': 'no-cache' }).end();
    return;
  }
  const { type, body, cacheControl = 'no-cache' } = answer;
  response.writeHead(200, { 'Content-Type': type, 'Cache-Control': cacheControl }).end(body);
}

/** A test server. `respond` replaces the plain answer, for a test that holds answers back. */
export async function startSite(
  respond?: (path: string, response: ServerResponse) => void,
): Promise<Site> {
  const server = createServer(({ url = '/' }, response) => {
    if (respond === undefined) {
      send(response, site.answer(url));
    } else {
      respond(url, response);
    }
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  if (address === null || typeof address === 'string') {
    throw new Error('the test server has no port');
  }
  const site: Site = {
    address: `http://127.0.0.1:${String(address.port)}`,
    answer: () => undefined,
    stop: async () => {
      if (!server.listening) return;
      server.closeAllConnections();
      await new Promise<void>((resolve) => {
        server.close(() => {
          resolve();
        });
      });
    },
  };
  return site;
}

export function launch(engine: BrowserType): Promise<Browser> {
  return engine.launch(
    engine.name() === 'chromium' ? { args: ['--disable-dev-shm-usage', '--disable-gpu'] } : {},
  );
}
