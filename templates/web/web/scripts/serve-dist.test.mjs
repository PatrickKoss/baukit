import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdir, mkdtemp, rm, symlink, writeFile } from 'node:fs/promises';
import { request as httpRequest } from 'node:http';
import { connect as netConnect } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { startDistServer } from './serve-dist.mjs';

const SCRIPT_PATH = fileURLToPath(new URL('./serve-dist.mjs', import.meta.url));

async function createFixture(t, { withCsp = true, withRuntimeConfig = true } = {}) {
  const root = await mkdtemp(join(tmpdir(), 'baukit-serve-dist-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const webRoot = join(root, 'web');
  const distDir = join(webRoot, 'dist');
  const assetsDir = join(distDir, 'assets');
  await mkdir(assetsDir, { recursive: true });
  await writeFile(join(root, 'secret.txt'), 'top-secret\n');
  await writeFile(join(distDir, 'index.html'), '<!doctype html><title>App</title>\n');
  await writeFile(join(assetsDir, 'app.js'), 'console.log("ok");\n');
  await writeFile(join(assetsDir, 'chunk.mjs'), 'export const x = 1;\n');
  await writeFile(join(assetsDir, 'app.css'), 'body { margin: 0; }\n');
  await writeFile(join(assetsDir, 'data.json'), '{"ok":true}\n');
  await writeFile(join(assetsDir, 'icon.svg'), '<svg></svg>\n');
  await writeFile(join(assetsDir, 'logo.png'), Buffer.from([0x89, 0x50, 0x4e, 0x47]));
  await writeFile(join(distDir, 'favicon.ico'), Buffer.from([0x00, 0x00, 0x01, 0x00]));
  await writeFile(join(assetsDir, 'font.woff2'), Buffer.from([0x77, 0x4f, 0x46, 0x32]));
  await writeFile(join(assetsDir, 'module.wasm'), Buffer.from([0x00, 0x61, 0x73, 0x6d]));
  await writeFile(join(distDir, 'manifest.webmanifest'), '{"name":"App"}\n');
  if (withCsp) {
    await writeFile(
      join(distDir, 'csp-template.txt'),
      [
        "default-src 'self'",
        "script-src 'self'",
        "connect-src 'self' @API_URL@ @POSTHOG_HOST@",
        "frame-ancestors 'none'",
        'upgrade-insecure-requests',
      ].join('\n') + '\n',
    );
  }
  if (withRuntimeConfig) {
    await mkdir(join(webRoot, 'nginx'), { recursive: true });
    await mkdir(join(webRoot, 'csp'), { recursive: true });
    await mkdir(join(webRoot, 'src'), { recursive: true });
    await writeFile(
      join(webRoot, 'nginx', 'runtime-values.conf'),
      [
        'API_URL url required apiUrl',
        'POSTHOG_HOST url optional posthogHost',
        'POPUP_SIGN_IN bool optional popupSignIn',
      ].join('\n') + '\n',
    );
    await writeFile(join(webRoot, 'src', 'product.ts'), "export const PRODUCT_NAME = 'demo';\n");
    await writeFile(
      join(webRoot, 'csp', 'origins.ts'),
      "export const RUNTIME_DEFAULTS = {\n  API_URL: 'http://localhost:8080',\n};\n",
    );
  }
  return { root, webRoot, distDir };
}

async function startFixtureServer(t, { distDir, webRoot, env = {} }) {
  const started = await startDistServer({
    host: '127.0.0.1',
    port: 0,
    dir: distDir,
    root: webRoot,
    env,
  });
  t.after(
    () =>
      new Promise((resolveClose) => {
        started.server.closeAllConnections?.();
        started.server.close(() => resolveClose());
      }),
  );
  return started;
}

function sendHttp(port, path, method = 'GET') {
  return new Promise((resolveResponse, rejectResponse) => {
    const req = httpRequest({ host: '127.0.0.1', port, path, method }, (res) => {
      const chunks = [];
      res.on('data', (chunk) => chunks.push(chunk));
      res.on('end', () => {
        resolveResponse({
          status: res.statusCode ?? 0,
          headers: res.headers,
          body: Buffer.concat(chunks).toString('utf8'),
        });
      });
    });
    req.on('error', rejectResponse);
    req.end();
  });
}

function sendRawRequest(port, rawRequestLine) {
  return new Promise((resolveResponse, rejectResponse) => {
    const socket = netConnect({ host: '127.0.0.1', port }, () => {
      socket.write(`${rawRequestLine} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n`);
    });
    const chunks = [];
    socket.on('data', (chunk) => chunks.push(chunk));
    socket.on('error', rejectResponse);
    socket.on('end', () => {
      const raw = Buffer.concat(chunks).toString('utf8');
      const statusMatch = /^HTTP\/1\.1 (\d{3})/u.exec(raw);
      resolveResponse({ status: Number(statusMatch?.[1] ?? 0), raw });
    });
  });
}

test('serves static files with accurate MIME types, cache control, and HEAD support', async (t) => {
  const { distDir, webRoot } = await createFixture(t);
  const { port } = await startFixtureServer(t, { distDir, webRoot });

  const cases = [
    ['/', 'text/html; charset=utf-8', 'no-cache'],
    ['/assets/app.js', 'text/javascript; charset=utf-8', 'public, max-age=31536000, immutable'],
    ['/assets/chunk.mjs', 'text/javascript; charset=utf-8', 'public, max-age=31536000, immutable'],
    ['/assets/app.css', 'text/css; charset=utf-8', 'public, max-age=31536000, immutable'],
    ['/assets/data.json', 'application/json; charset=utf-8', 'public, max-age=31536000, immutable'],
    ['/assets/icon.svg', 'image/svg+xml', 'public, max-age=31536000, immutable'],
    ['/assets/logo.png', 'image/png', 'public, max-age=31536000, immutable'],
    ['/favicon.ico', 'image/x-icon', 'no-cache'],
    ['/assets/font.woff2', 'font/woff2', 'public, max-age=31536000, immutable'],
    ['/assets/module.wasm', 'application/wasm', 'public, max-age=31536000, immutable'],
    ['/manifest.webmanifest', 'application/manifest+json; charset=utf-8', 'no-cache'],
  ];

  for (const [path, expectedType, expectedCache] of cases) {
    const res = await sendHttp(port, path);
    assert.equal(res.status, 200, path);
    assert.equal(res.headers['content-type'], expectedType, path);
    assert.equal(res.headers['cache-control'], expectedCache, path);
  }

  const head = await sendHttp(port, '/assets/app.js', 'HEAD');
  assert.equal(head.status, 200);
  assert.equal(head.body, '');
  assert.equal(head.headers['content-type'], 'text/javascript; charset=utf-8');
});

test('falls back to index.html for SPA routes and 404s missing static assets', async (t) => {
  const { distDir, webRoot } = await createFixture(t);
  const { port } = await startFixtureServer(t, { distDir, webRoot });

  const spa = await sendHttp(port, '/settings/profile');
  assert.equal(spa.status, 200);
  assert.equal(spa.headers['content-type'], 'text/html; charset=utf-8');
  assert.match(spa.body, /<title>App<\/title>/u);

  const missingAsset = await sendHttp(port, '/assets/missing.js');
  assert.equal(missingAsset.status, 404);

  const missingExtension = await sendHttp(port, '/missing.css');
  assert.equal(missingExtension.status, 404);

  const missingAssetNoExt = await sendHttp(port, '/assets/no-extension');
  assert.equal(missingAssetNoExt.status, 404);

  await mkdir(join(distDir, 'nested', 'index.html'), { recursive: true });
  const nestedDirIndex = await sendHttp(port, '/nested/');
  assert.equal(nestedDirIndex.status, 200);
  assert.match(nestedDirIndex.body, /<title>App<\/title>/u);
});

test('rejects traversal, null bytes, symlink escapes, and unsafe methods', async (t) => {
  const { root, distDir, webRoot } = await createFixture(t);
  await symlink(join(root, 'secret.txt'), join(distDir, 'escaped.txt'));
  await symlink(join(root, 'does-not-exist.txt'), join(distDir, 'broken-escape'));
  const { port } = await startFixtureServer(t, { distDir, webRoot });

  for (const rawPath of [
    '/../secret.txt',
    '/assets/../../secret.txt',
    '/%2e%2e/secret.txt',
    '/%2E%2E/secret.txt',
    '/.%2e/secret.txt',
    '/%2e%2e%2fsecret.txt',
    '/%00index.html',
    '/%5csecret.txt',
  ]) {
    const res = await sendRawRequest(port, `GET ${rawPath}`);
    assert.equal(res.status, 400, rawPath);
    assert.doesNotMatch(res.raw, /top-secret/u, rawPath);
  }

  const symlinkEscape = await sendHttp(port, '/escaped.txt');
  assert.equal(symlinkEscape.status, 403);
  assert.doesNotMatch(symlinkEscape.body, /top-secret/u);

  const brokenEscape = await sendHttp(port, '/broken-escape');
  assert.equal(brokenEscape.status, 403);

  for (const method of ['POST', 'PUT', 'DELETE']) {
    const res = await sendHttp(port, '/', method);
    assert.equal(res.status, 405, method);
    assert.equal(res.headers['allow'], 'GET, HEAD', method);
  }
});

test('sends security headers, renders CSP, and serves runtime-config.json', async (t) => {
  const { distDir, webRoot } = await createFixture(t);
  const { port } = await startFixtureServer(t, { distDir, webRoot });

  const home = await sendHttp(port, '/');
  assert.equal(home.status, 200);
  assert.equal(
    home.headers['content-security-policy'],
    "default-src 'self'; script-src 'self'; connect-src 'self' http://localhost:8080; frame-ancestors 'none'",
  );
  assert.equal(home.headers['x-content-type-options'], 'nosniff');
  assert.equal(home.headers['x-frame-options'], 'DENY');
  assert.equal(home.headers['referrer-policy'], 'no-referrer');
  assert.equal(home.headers['permissions-policy'], 'camera=(), microphone=(), geolocation=()');
  assert.equal(home.headers['cross-origin-opener-policy'], 'same-origin');
  assert.equal(home.headers['cross-origin-resource-policy'], 'same-origin');
  assert.equal(home.headers['cross-origin-embedder-policy'], undefined);

  const config = await sendHttp(port, '/runtime-config.json');
  assert.equal(config.status, 200);
  assert.equal(config.headers['cache-control'], 'no-store');
  assert.deepEqual(JSON.parse(config.body), { apiUrl: 'http://localhost:8080' });
});

test('adjusts Cross-Origin-Opener-Policy when popup sign-in is enabled', async (t) => {
  const { distDir, webRoot } = await createFixture(t);
  const { port } = await startFixtureServer(t, {
    distDir,
    webRoot,
    env: { BAUKIT_WEB_POPUP_SIGN_IN: 'true' },
  });

  const home = await sendHttp(port, '/');
  assert.equal(home.headers['cross-origin-opener-policy'], 'same-origin-allow-popups');

  const callback = await sendHttp(port, '/callback?code=x&state=y');
  assert.equal(callback.status, 200);
  assert.equal(callback.headers['cross-origin-opener-policy'], undefined);

  const popupStart = await sendHttp(port, '/sign-in-popup.html');
  assert.equal(popupStart.headers['cross-origin-opener-policy'], undefined);
});

test('shuts down cleanly on SIGTERM', async (t) => {
  const { distDir, webRoot } = await createFixture(t);
  const child = spawn(
    process.execPath,
    [SCRIPT_PATH, '--host', '127.0.0.1', '--port', '0', '--dir', distDir, '--root', webRoot],
    { stdio: ['ignore', 'pipe', 'pipe'] },
  );
  t.after(() => {
    if (child.exitCode === null) {
      child.kill('SIGKILL');
    }
  });

  const url = await new Promise((resolveUrl, rejectUrl) => {
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (chunk) => {
      stdout += chunk.toString('utf8');
      const match = /serve-dist listening on (http:\/\/[^\s]+)/u.exec(stdout);
      if (match !== null) {
        resolveUrl(match[1]);
      }
    });
    child.stderr.on('data', (chunk) => {
      stderr += chunk.toString('utf8');
    });
    child.once('exit', (code) => {
      rejectUrl(new Error(`serve-dist exited early (${String(code)}): ${stderr}`));
    });
  });

  const port = Number(new URL(url).port);
  const response = await sendHttp(port, '/');
  assert.equal(response.status, 200);

  const exitCode = await new Promise((resolveExit) => {
    child.once('exit', (code) => resolveExit(code));
    child.kill('SIGTERM');
  });
  assert.equal(exitCode, 0);
});

test('caches static file buffers in memory across repeated requests', async (t) => {
  const { distDir, webRoot } = await createFixture(t);
  const { port } = await startFixtureServer(t, { distDir, webRoot });

  const first = await sendHttp(port, '/assets/app.js');
  assert.equal(first.status, 200);
  assert.equal(first.body, 'console.log("ok");\n');

  await writeFile(join(distDir, 'assets', 'app.js'), 'console.log("modified");\n');
  const second = await sendHttp(port, '/assets/app.js');
  assert.equal(second.status, 200);
  assert.equal(second.body, 'console.log("ok");\n');
});
