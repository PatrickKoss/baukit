#!/usr/bin/env node
import { lstatSync, readdirSync, readFileSync, realpathSync, statSync } from 'node:fs';
import { createServer } from 'node:http';
import { basename, dirname, extname, join, resolve, sep } from 'node:path';
import { pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';

const DEFAULT_CSP = "default-src 'self'; frame-ancestors 'none'";
const DEFAULT_HOST = '127.0.0.1';
const RUNTIME_CONFIG_PATH = '/runtime-config.json';
const POPUP_START_PATH = '/sign-in-popup.html';
const CSP_TEMPLATE_FILE = 'csp-template.txt';
const RUNTIME_VALUES_FILE = 'nginx/runtime-values.conf';
const PRODUCT_VALUES_DIR = 'nginx/product.d';
const UPGRADE_DIRECTIVE = 'upgrade-insecure-requests';
const SLOT_PATTERN = /^@([A-Z][A-Z0-9_]*)@$/u;
const ENCODED_FORBIDDEN = /%00|%2f|%5c|(?:^|\/)%2e%2e(?:\/|$)/iu;

const MIME_TYPES = {
  '.css': 'text/css; charset=utf-8',
  '.html': 'text/html; charset=utf-8',
  '.ico': 'image/x-icon',
  '.jpeg': 'image/jpeg',
  '.jpg': 'image/jpeg',
  '.js': 'text/javascript; charset=utf-8',
  '.json': 'application/json; charset=utf-8',
  '.map': 'application/json; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8',
  '.png': 'image/png',
  '.svg': 'image/svg+xml',
  '.txt': 'text/plain; charset=utf-8',
  '.wasm': 'application/wasm',
  '.webmanifest': 'application/manifest+json; charset=utf-8',
  '.webp': 'image/webp',
  '.woff': 'font/woff',
  '.woff2': 'font/woff2',
};

function isMissing(error) {
  return error instanceof Error && 'code' in error && error.code === 'ENOENT';
}

function nonEmpty(value) {
  return typeof value === 'string' && value.trim() !== '' ? value : undefined;
}

function readOptionalText(path) {
  try {
    return readFileSync(path, 'utf8');
  } catch (error) {
    if (isMissing(error)) return null;
    throw error;
  }
}

function parseDotEnv(text) {
  const values = {};
  for (const rawLine of text.split('\n')) {
    const line = rawLine.trim();
    if (line === '' || line.startsWith('#')) continue;
    const eq = line.indexOf('=');
    if (eq <= 0) continue;
    const key = line.slice(0, eq).trim();
    let value = line.slice(eq + 1).trim();
    if (
      (value.startsWith('"') && value.endsWith('"')) ||
      (value.startsWith("'") && value.endsWith("'"))
    ) {
      value = value.slice(1, -1);
    }
    values[key] = value;
  }
  return values;
}

function readEnvFiles(webRoot) {
  const combined = {};
  for (const name of ['.env', '.env.local']) {
    const text = readOptionalText(join(webRoot, name));
    if (text !== null) Object.assign(combined, parseDotEnv(text));
  }
  return combined;
}

function parseRuntimeDefaults(webRoot) {
  const originsText = readOptionalText(join(webRoot, 'csp', 'origins.ts'));
  if (originsText === null) return {};
  const productText = readOptionalText(join(webRoot, 'src', 'product.ts')) ?? '';
  const productName = /export\s+const\s+PRODUCT_NAME\s*=\s*['"]([^'"]+)['"]/u.exec(
    productText,
  )?.[1];
  const constants = {};
  const issuerMatch = /const\s+LOCAL_ISSUER\s*=\s*([`'"])([^`'"]+)\1/u.exec(originsText);
  if (issuerMatch !== null) {
    constants['LOCAL_ISSUER'] =
      productName === undefined
        ? issuerMatch[2]
        : issuerMatch[2].replaceAll('${PRODUCT_NAME}', productName);
  }
  const defaultsBlock = /export\s+const\s+RUNTIME_DEFAULTS[^=]*=\s*\{([\s\S]*?)\};/u.exec(
    originsText,
  )?.[1];
  if (defaultsBlock === undefined) return {};
  const defaults = {};
  for (const rawLine of defaultsBlock.split('\n')) {
    const line = rawLine.trim();
    if (line === '' || line.startsWith('//')) continue;
    const stringEntry = /^([A-Z][A-Z0-9_]*)\s*:\s*['"]([^'"]*)['"]\s*,?$/u.exec(line);
    if (stringEntry !== null) {
      defaults[stringEntry[1]] = stringEntry[2];
      continue;
    }
    const refEntry = /^([A-Z][A-Z0-9_]*)\s*:\s*([A-Z][A-Z0-9_]*)\s*,?$/u.exec(line);
    if (refEntry !== null && constants[refEntry[2]] !== undefined) {
      defaults[refEntry[1]] = constants[refEntry[2]];
    }
  }
  return defaults;
}

function parseRuntimeValueSpecs(webRoot) {
  const baseText = readOptionalText(join(webRoot, RUNTIME_VALUES_FILE));
  if (baseText === null) return [];
  const chunks = [baseText];
  const productDir = join(webRoot, PRODUCT_VALUES_DIR);
  try {
    for (const file of readdirSync(productDir)
      .filter((n) => n.endsWith('.values'))
      .sort()) {
      chunks.push(readFileSync(join(productDir, file), 'utf8'));
    }
  } catch (error) {
    if (!isMissing(error)) throw error;
  }
  const specs = [];
  for (const rawLine of chunks.join('\n').split('\n')) {
    const line = rawLine.trim();
    if (line === '' || line.startsWith('#')) continue;
    const [name = '', kind = '', , key = ''] = line.split(/\s+/u);
    if (name !== '' && kind !== '' && key !== '') specs.push({ name, kind, key });
  }
  return specs;
}

function originOf(value) {
  return value === undefined || value.trim() === '' ? undefined : new URL(value).origin;
}

function clerkOrigin(value) {
  const prefix = /^pk_(?:live|test)_/u;
  if (value === undefined || !prefix.test(value)) return undefined;
  const encoded = value.replace(prefix, '').replaceAll('-', '+').replaceAll('_', '/');
  const host = Buffer.from(encoded, 'base64').toString('utf8').replace(/\$$/u, '');
  return host === '' ? undefined : `https://${host}`;
}

function renderPolicyTemplate(template, slots) {
  const directives = [];
  let insecure = false;
  for (const rawLine of template.split('\n')) {
    const line = rawLine.trim();
    if (line === '') continue;
    const [name, ...sources] = line.split(/\s+/u);
    const seen = new Set();
    const resolved = [];
    for (const source of sources) {
      const slot = SLOT_PATTERN.exec(source)?.[1];
      const next = slot === undefined ? source : slots[slot];
      if (next === undefined || seen.has(next)) continue;
      if (next.startsWith('http:')) insecure = true;
      seen.add(next);
      resolved.push(next);
    }
    if (sources.length > 0 && resolved.length === 0) resolved.push("'none'");
    directives.push([name, resolved]);
  }
  return directives
    .filter(([name]) => !(insecure && name === UPGRADE_DIRECTIVE))
    .map(([name, sources]) => (sources.length === 0 ? name : `${name} ${sources.join(' ')}`))
    .join('; ');
}

function loadRuntimeContext(distRoot, webRoot, env) {
  const mergedEnv = { ...readEnvFiles(webRoot), ...env };
  const defaults = parseRuntimeDefaults(webRoot);
  const specs = parseRuntimeValueSpecs(webRoot);
  const values = {};
  const configBody = {};
  const slots = {};

  for (const spec of specs) {
    const raw =
      nonEmpty(mergedEnv[`BAUKIT_WEB_${spec.name}`]) ??
      nonEmpty(mergedEnv[`VITE_${spec.name}`]) ??
      nonEmpty(defaults[spec.name]);
    values[spec.name] = raw;
    if (raw !== undefined) configBody[spec.key] = spec.kind === 'bool' ? raw === 'true' : raw;
    if (spec.kind === 'url') slots[spec.name] = originOf(raw);
    else if (spec.kind === 'clerk-key') slots[spec.name] = clerkOrigin(raw);
  }

  const popupSignIn =
    (values['POPUP_SIGN_IN'] ?? nonEmpty(mergedEnv['BAUKIT_WEB_POPUP_SIGN_IN'])) === 'true';
  const cspTemplate = readOptionalText(join(distRoot, CSP_TEMPLATE_FILE));
  const csp = cspTemplate === null ? DEFAULT_CSP : renderPolicyTemplate(cspTemplate, slots);
  return { csp, popupSignIn, runtimeConfigJson: `${JSON.stringify(configBody)}\n` };
}

function isSignInCallback(requestUrl) {
  const query = new URLSearchParams(/\?([^#]*)/u.exec(requestUrl)?.[1]);
  return query.has('state') && (query.has('code') || query.has('error'));
}

function buildSecurityHeaders(context, requestUrl) {
  const [pathname = '/'] = requestUrl.split(/[?#]/u);
  const headers = {
    'Content-Security-Policy': context.csp,
    'Cross-Origin-Resource-Policy': 'same-origin',
    'Permissions-Policy': 'camera=(), microphone=(), geolocation=()',
    'Referrer-Policy': 'no-referrer',
    'X-Content-Type-Options': 'nosniff',
    'X-Frame-Options': 'DENY',
  };
  if (!context.popupSignIn) {
    headers['Cross-Origin-Opener-Policy'] = 'same-origin';
  } else if (pathname !== POPUP_START_PATH && !isSignInCallback(requestUrl)) {
    headers['Cross-Origin-Opener-Policy'] = 'same-origin-allow-popups';
  }
  return headers;
}

function isInsideRoot(root, target) {
  return target === root || target.startsWith(`${root}${sep}`);
}

function decodeRequestPath(requestUrl) {
  if (typeof requestUrl !== 'string' || requestUrl.includes('\0') || requestUrl.includes('\\')) {
    return null;
  }
  const [rawPath = ''] = requestUrl.split(/[?#]/u);
  if (
    !rawPath.startsWith('/') ||
    ENCODED_FORBIDDEN.test(rawPath) ||
    rawPath.split('/').includes('..')
  ) {
    return null;
  }
  let decoded;
  try {
    decoded = decodeURIComponent(rawPath);
  } catch (error) {
    if (error instanceof URIError) return null;
    throw error;
  }
  if (
    !decoded.startsWith('/') ||
    decoded.includes('\0') ||
    decoded.includes('\\') ||
    decoded.split('/').includes('..')
  ) {
    return null;
  }
  return decoded;
}

function verifyRealContainment(distRoot, filePath) {
  try {
    const real = realpathSync(filePath);
    if (!isInsideRoot(distRoot, real)) return null;
    return statSync(real).isFile() ? real : undefined;
  } catch (error) {
    if (isMissing(error)) return undefined;
    throw error;
  }
}

function resolveStaticFile(distRoot, decodedPath) {
  const candidate = resolve(distRoot, `.${decodedPath}`);
  if (!isInsideRoot(distRoot, candidate)) return { status: 403 };

  let lstat = null;
  try {
    lstat = lstatSync(candidate);
  } catch (error) {
    if (!isMissing(error)) throw error;
  }

  if (lstat !== null) {
    let stat;
    try {
      stat = statSync(candidate);
    } catch (error) {
      if (isMissing(error)) return { status: 403 };
      throw error;
    }
    const target = stat.isDirectory() ? join(candidate, 'index.html') : candidate;
    const real = verifyRealContainment(distRoot, target);
    if (real === null) return { status: 403 };
    if (real !== undefined) {
      return { status: 200, filePath: real, isAsset: decodedPath.startsWith('/assets/') };
    }
  }

  if (decodedPath.startsWith('/assets/') || extname(basename(decodedPath)) !== '') {
    return { status: 404 };
  }

  const realFallback = verifyRealContainment(distRoot, join(distRoot, 'index.html'));
  if (realFallback === null) return { status: 403 };
  if (realFallback === undefined) return { status: 404 };
  return { status: 200, filePath: realFallback, isAsset: false };
}

function sendResponse(response, method, { status, headers, body }) {
  const buffer = Buffer.isBuffer(body) ? body : Buffer.from(body, 'utf8');
  response.writeHead(status, { ...headers, 'Content-Length': String(buffer.length) });
  response.end(method === 'HEAD' ? undefined : buffer);
}

/** Creates an HTTP server serving a prebuilt `dist/` directory with security headers. */
function createDistServer({ dir = 'dist', root, env = process.env, csp } = {}) {
  const resolvedDir = resolve(dir);
  const distRoot = realpathSync(resolvedDir);
  const webRoot = resolve(
    root ?? (basename(resolvedDir) === 'dist' ? dirname(resolvedDir) : process.cwd()),
  );
  const runtime = loadRuntimeContext(distRoot, webRoot, env);
  const context = csp === undefined ? runtime : { ...runtime, csp };
  const fileCache = new Map();

  function readCachedFile(filePath) {
    let buffer = fileCache.get(filePath);
    if (buffer === undefined) {
      buffer = readFileSync(filePath);
      fileCache.set(filePath, buffer);
    }
    return buffer;
  }

  return createServer((request, response) => {
    const method = request.method ?? 'GET';
    const requestUrl = request.url ?? '/';
    const headers = buildSecurityHeaders(context, requestUrl);

    if (method !== 'GET' && method !== 'HEAD') {
      sendResponse(response, method, {
        status: 405,
        headers: { ...headers, Allow: 'GET, HEAD', 'Content-Type': 'text/plain; charset=utf-8' },
        body: 'Method Not Allowed\n',
      });
      return;
    }

    const decodedPath = decodeRequestPath(requestUrl);
    if (decodedPath === null) {
      sendResponse(response, method, {
        status: 400,
        headers: { ...headers, 'Content-Type': 'text/plain; charset=utf-8' },
        body: 'Bad Request\n',
      });
      return;
    }

    if (decodedPath === RUNTIME_CONFIG_PATH) {
      sendResponse(response, method, {
        status: 200,
        headers: {
          ...headers,
          'Cache-Control': 'no-store',
          'Content-Type': 'application/json; charset=utf-8',
        },
        body: context.runtimeConfigJson,
      });
      return;
    }

    const resolved = resolveStaticFile(distRoot, decodedPath);
    if (resolved.status !== 200) {
      const label = resolved.status === 403 ? 'Forbidden\n' : 'Not Found\n';
      sendResponse(response, method, {
        status: resolved.status,
        headers: { ...headers, 'Content-Type': 'text/plain; charset=utf-8' },
        body: label,
      });
      return;
    }

    const extension = extname(resolved.filePath).toLowerCase();
    const contentType = MIME_TYPES[extension] ?? 'application/octet-stream';
    const cacheControl = resolved.isAsset ? 'public, max-age=31536000, immutable' : 'no-cache';
    sendResponse(response, method, {
      status: 200,
      headers: { ...headers, 'Cache-Control': cacheControl, 'Content-Type': contentType },
      body: readCachedFile(resolved.filePath),
    });
  });
}

function parsePort(rawPort) {
  if (rawPort === undefined || !/^[0-9]+$/u.test(rawPort)) {
    throw new Error('serve-dist: --port or E2E_WEB_PORT must be an integer between 0 and 65535');
  }
  const port = Number(rawPort);
  if (!Number.isSafeInteger(port) || port < 0 || port > 65535) {
    throw new Error(`serve-dist: port out of range: ${rawPort}`);
  }
  return port;
}

/** Starts the static `dist/` server and returns the bound server instance and address. */
export async function startDistServer({
  host = DEFAULT_HOST,
  port,
  dir = 'dist',
  root,
  env = process.env,
  csp,
} = {}) {
  const server = createDistServer({ dir, root, env, csp });
  await new Promise((resolveListen, rejectListen) => {
    server.once('error', rejectListen);
    server.listen(port, host, () => {
      server.removeListener('error', rejectListen);
      resolveListen();
    });
  });
  const address = server.address();
  const boundPort = typeof address === 'object' && address !== null ? address.port : port;
  return { server, host, port: boundPort, url: `http://${host}:${String(boundPort)}` };
}

const invokedPath =
  process.argv[1] === undefined ? null : pathToFileURL(resolve(process.argv[1])).href;
if (invokedPath === import.meta.url) {
  const { values } = parseArgs({
    options: {
      dir: { type: 'string', default: 'dist' },
      host: { type: 'string', default: DEFAULT_HOST },
      port: { type: 'string' },
      root: { type: 'string' },
    },
  });
  const port = parsePort(values.port ?? process.env['E2E_WEB_PORT']);
  const { server, url } = await startDistServer({
    dir: values.dir,
    host: values.host,
    port,
    root: values.root,
  });
  const shutdown = () => {
    server.closeAllConnections?.();
    server.close(() => {
      process.exit(0);
    });
  };
  process.once('SIGTERM', shutdown);
  process.once('SIGINT', shutdown);
  process.stdout.write(`serve-dist listening on ${url}\n`);
}
