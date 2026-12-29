import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { extname, join, resolve, sep } from 'node:path';

/** Two people who share one browser. The words of each appear nowhere else in the app. */
export const FIRST = account('first');
export const SECOND = account('second');
/** A page of the same origin without the app. */
export const PAGE_WITHOUT_APP = '/without-the-app';
/** Answers when the test wakes the page that asked. */
export const FREEZE_PATH = '/freeze';
/** A service worker with the caching rules of the export. The generated app registers none. */
export const WORKER_PATH = '/sw.js';
/** Keeps the page with a one-time code during the sign-in. */
export const HOLD_PATH = '/auth/session/return';
export const REDEEM_PATH = '/tickets/redeem';
/** The page that the worker stores while it installs. */
export const START_PAGE = '/index.html';

const ACCOUNTS = [FIRST, SECOND];
const OPERATION_ID = '4f0c7d5e-3f58-4a51-9d1b-6a4d2f7c8e90';
export const TOKEN_LIFETIME_SECONDS = 600;
const TOKEN_ID_CHARACTERS = 16;
/** A page counts the lifetime of a token from the moment it arrives. */
const ARRIVAL_MS = 500;
const CONTENT_TYPES = {
  '.css': 'text/css',
  '.html': 'text/html',
  '.ico': 'image/x-icon',
  '.js': 'text/javascript',
  '.json': 'application/json',
  '.png': 'image/png',
  '.ttf': 'font/ttf',
};

function account(name) {
  return {
    name,
    profileId: `profile-of-the-${name}-person`,
    subject: `subject-of-the-${name}-person`,
    item: `Note of the ${name} person`,
  };
}

function deferred() {
  const result = {};
  result.promise = new Promise((done) => {
    result.resolve = done;
  });
  return result;
}

export const json = (body, status = 200) => ({
  status,
  headers: { 'content-type': 'application/json' },
  data: JSON.stringify(body),
});
export const html = (data) => ({ headers: { 'content-type': 'text/html' }, data });
const failed = (status, code) =>
  json({ error: { code, message: code, requestId: 'request', details: {} } }, status);
const refused = (code) => failed(401, code);

export function unsignedToken(claims, signature) {
  const part = (value) => Buffer.from(JSON.stringify(value)).toString('base64url');
  return `${part({ alg: 'none', kid: 'key' })}.${part(claims)}.${signature}`;
}

async function bodyOf(request) {
  const chunks = [];
  for await (const chunk of request) chunks.push(chunk);
  return Buffer.concat(chunks).toString('utf8');
}

/** Serves a web export and answers as its sign-in provider and its API. */
export class AppServer {
  /** While true, nobody can renew a session. */
  outage = false;
  tokenSeconds = TOKEN_LIFETIME_SECONDS;
  /** More answers of the API by path. Without one, a path gets a file of the export. */
  answers = new Map();
  /** Every request with its headers and body. */
  requests = [];

  #directory;
  #policy;
  #origin;
  #server;
  #session;
  #returnPage;
  #signIns = 0;
  #tokens = 0;
  #tokensExpireAt = 0;
  #lastToken = new Map();
  #erased = new Set();
  #held = new Map();

  /** `policy` is the Content-Security-Policy of the pages. */
  constructor(directory, issuer, { policy } = {}) {
    this.#directory = resolve(directory);
    this.#policy = policy;
    this.#origin = new URL(issuer).origin;
  }

  start() {
    const { hostname, port } = new URL(this.#origin);
    this.#server = createServer((request, response) => {
      this.#reply(request).then(
        ({ status = 200, headers, data }) => response.writeHead(status, headers).end(data),
        () => response.writeHead(404).end(),
      );
    });
    return new Promise((done, fail) => {
      this.#server.once('error', fail);
      this.#server.listen(Number(port), hostname, done);
    });
  }

  stop() {
    this.#server.closeAllConnections();
    return new Promise((done) => this.#server.close(done));
  }

  /** Lets the next request for `path` wait until `release`. `arrived` resolves when it is there. */
  hold(path) {
    const arrived = deferred();
    const released = deferred();
    this.#held.set(path, { arrived, released });
    return { arrived: arrived.promise, release: released.resolve };
  }

  /** Deletes the account and its session. Returns what the app reads from its last token. */
  erase(erased) {
    this.#erased.add(erased.subject);
    if (this.#session?.account === erased) this.#session = undefined;
    return this.#lastToken.get(erased.subject);
  }

  /** Refuses the next renewal, as a provider does after an administrator ended the session. */
  endSession() {
    this.#session = undefined;
  }

  async untilTokensExpired() {
    const left = this.#tokensExpireAt + ARRIVAL_MS - Date.now();
    await new Promise((done) => setTimeout(done, left));
  }

  async #reply(request) {
    const url = new URL(request.url, this.#origin);
    const { method, headers } = request;
    const body = await bodyOf(request);
    this.requests.push({ method, url: request.url, headers, body });
    const held = this.#held.get(url.pathname);
    this.#held.delete(url.pathname);
    held?.arrived.resolve();
    await held?.released.promise;
    const reply = this.#provider(url) ?? this.#sessionRoute(url, body) ?? this.#api(request, url);
    const { headers: replyHeaders, ...rest } = reply ?? (await this.#file(url.pathname));
    return { ...rest, headers: { 'referrer-policy': 'no-referrer', ...replyHeaders } };
  }

  #provider({ pathname, searchParams }) {
    const discovery = '/.well-known/openid-configuration';
    if (pathname.endsWith(discovery)) {
      const issuer = `${this.#origin}${pathname.slice(0, -discovery.length)}`;
      return json({
        issuer,
        authorization_endpoint: `${issuer}/authorize`,
        token_endpoint: `${issuer}/token`,
        end_session_endpoint: `${issuer}/logout`,
      });
    }
    if (!pathname.endsWith('/authorize')) return undefined;
    const links = ACCOUNTS.map(({ name }) => {
      const target = new URL(searchParams.get('redirect_uri'));
      target.searchParams.set('code', name);
      target.searchParams.set('state', searchParams.get('state'));
      return `<a href="${target.href.replaceAll('&', '&amp;')}">${name}</a>`;
    });
    return html(`<!doctype html><title>Provider</title>${links.join(' ')}`);
  }

  #sessionRoute({ pathname }, body) {
    if (pathname === '/auth/session/exchange') {
      const { code, returnKey } = JSON.parse(body);
      this.#signIns += 1;
      this.#session = {
        account: ACCOUNTS.find(({ name }) => name === code),
        sid: `session-${this.#signIns}`,
      };
      return json({ ...this.#issueToken(), returnRoute: this.#takeReturnRoute(returnKey) });
    }
    if (pathname === HOLD_PATH) {
      this.#returnPage = JSON.parse(body);
      return { status: 204 };
    }
    if (pathname === '/auth/session/refresh') {
      if (this.outage) return failed(503, 'unavailable');
      return this.#session === undefined ? refused('session_invalid') : json(this.#issueToken());
    }
    if (pathname === '/auth/session/logout') {
      this.#session = undefined;
      return { status: 204 };
    }
    return undefined;
  }

  #api({ method, headers }, { pathname }) {
    if (pathname === PAGE_WITHOUT_APP) return html('<!doctype html><title>No app</title>');
    if (pathname === FREEZE_PATH || pathname === REDEEM_PATH) return { status: 204 };
    if (pathname !== '/me' && pathname !== '/items') return this.answers.get(pathname);
    const claims = headers.authorization?.split('.')[1] ?? '';
    const caller = ACCOUNTS.find(({ subject }) =>
      Buffer.from(claims, 'base64url').toString('utf8').includes(subject),
    );
    if (caller === undefined) return refused('unauthorized');
    if (this.#erased.has(caller.subject)) return refused('profile_erased');
    if (pathname === '/items') {
      return json([{ id: `item-of-the-${caller.name}-person`, name: caller.item }]);
    }
    if (method !== 'DELETE') return json({ id: caller.profileId, subject: caller.subject });
    this.erase(caller);
    const completedAt = new Date().toISOString();
    return json({ status: 'completed', operationId: OPERATION_ID, completedAt });
  }

  #takeReturnRoute(returnKey) {
    if (returnKey === undefined || this.#returnPage?.returnKey !== returnKey) return undefined;
    const { route } = this.#returnPage;
    this.#returnPage = undefined;
    return route;
  }

  #issueToken() {
    const { account: owner, sid } = this.#session;
    const now = Date.now();
    const tokenIssuedAt = Math.floor(now / 1000);
    this.#tokens += 1;
    const tokenId = String(this.#tokens).padStart(TOKEN_ID_CHARACTERS, '0');
    const claims = {
      iss: this.#origin,
      sub: owner.subject,
      sid,
      iat: tokenIssuedAt,
      exp: tokenIssuedAt + TOKEN_LIFETIME_SECONDS,
    };
    this.#lastToken.set(owner.subject, {
      issuer: claims.iss,
      subject: claims.sub,
      tokenIssuedAt,
      tokenId,
      sessionId: sid,
    });
    this.#tokensExpireAt = now + this.tokenSeconds * 1000;
    return {
      accessToken: unsignedToken(claims, tokenId),
      expiresAt: this.#tokensExpireAt,
      expiresIn: this.tokenSeconds,
      subject: owner.subject,
    };
  }

  async #file(pathname) {
    const path = resolve(join(this.#directory, decodeURIComponent(pathname)));
    const isFile = path.startsWith(this.#directory + sep) && extname(path) !== '';
    const page = isFile ? path : join(this.#directory, 'index.html');
    const file = pathname === WORKER_PATH ? join(import.meta.dirname, 'worker.js') : page;
    const type = CONTENT_TYPES[extname(file)] ?? 'application/octet-stream';
    const policy = this.#policy === undefined ? {} : { 'content-security-policy': this.#policy };
    return { headers: { 'content-type': type, ...policy }, data: await readFile(file) };
  }
}
