import { existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import {
  defineConfig,
  mergeConfig,
  type Plugin,
  type UserConfigExport,
  type UserConfigFnPromise,
} from 'vite';

import base from '../../vite.config.ts';
import { EXPLORE_STUBS, findStub, isApiCall, MISSING_STUB_STATUS } from './stubs.ts';

const DIST = fileURLToPath(new URL('../../dist', import.meta.url));

/** Serves the API from the stubs of the browser specs, on the origin of the app. */
const apiStubs: Plugin = {
  name: 'explore-api-stubs',
  enforce: 'post',
  configurePreviewServer({ middlewares }) {
    middlewares.use((request, response, next) => {
      const url = new URL(request.url ?? '/', `http://${request.headers.host ?? 'localhost'}`);
      const stub = findStub(url.href, EXPLORE_STUBS, request.method);
      if (
        stub === undefined &&
        (!isApiCall(request.headers) || existsSync(`${DIST}${url.pathname}`))
      ) {
        next();
        return;
      }
      const title = `No stub in e2e/qa.config.ts for ${request.method ?? ''} ${url.pathname}`;
      if (stub === undefined) process.stderr.write(`${title}\n`);
      response.statusCode = stub?.status ?? MISSING_STUB_STATUS;
      response.setHeader('Content-Type', 'application/json');
      response.end(JSON.stringify(stub === undefined ? { title } : stub.body));
    });
  },
};

/** Adds the stubs to the build config of the app, which is an object or a function. */
export function withApiStubs(app: UserConfigExport): UserConfigFnPromise {
  return async (env) => {
    const config = await (typeof app === 'function' ? app(env) : app);
    return mergeConfig(config, { plugins: [apiStubs] });
  };
}

export default defineConfig(withApiStubs(base));
