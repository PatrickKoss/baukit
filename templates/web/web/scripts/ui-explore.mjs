// Runs e2e/explore/spec.ts with Bombadil against the stubbed e2e build. `make ui-explore` calls it.
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

const WEB = dirname(dirname(fileURLToPath(import.meta.url)));
const LOOPBACK = resolve(WEB, '../scripts/with-loopback-network.sh');
const ISOLATED = 'BAUKIT_UI_EXPLORE_ISOLATED';
const PORT = process.env.E2E_WEB_PORT ?? '4173';
const ORIGIN = `http://localhost:${PORT}`;
const TRACE = 'reports/ui-explore/trace';
const REPLAY_TRACE = 'reports/ui-explore/replay';
const SERVER_START_MS = 30_000;
const POLL_MS = 100;
const STOP_MS = Number(process.env.UI_EXPLORE_STOP_MS ?? 10_000);
const VIOLATION = 2;
const SIGNAL_EXIT_CODES = { SIGHUP: 129, SIGINT: 130, SIGTERM: 143 };

const { values: options } = parseArgs({
  options: {
    'time-limit': { type: 'string', default: '60s' },
    replay: { type: 'string' },
  },
});

/** Starts a program in its own process group, so that Ctrl-C reaches it only through this script. */
function start(command, args, stdio) {
  const child = spawn(command, args, { cwd: WEB, stdio, detached: true });
  return {
    pid: child.pid,
    stdout: child.stdout,
    closed: once(child, 'close').then(([code]) => code),
  };
}

function signalAll(pids, signal) {
  for (const pid of pids) {
    try {
      process.kill(pid, signal);
    } catch (error) {
      if (error.code !== 'ESRCH') throw error;
    }
  }
}

/** Finds Chrome by its profile directory, because Bombadil starts it in a process group of its own. */
function stopProcessesUsing(directory) {
  const processes = execFileSync('ps', ['-A', '-ww', '-o', 'pid=,args='], {
    encoding: 'utf8',
    maxBuffer: Infinity,
  })
    .split('\n')
    .filter((line) => line.includes(directory))
    .map((line) => Number.parseInt(line, 10));
  signalAll(processes, 'SIGKILL');
}

/** Bombadil stops its Chrome on SIGINT only: https://github.com/antithesishq/bombadil/issues/551 */
async function stopBombadil({ pid, closed }) {
  signalAll([-pid], 'SIGINT');
  const stopped = closed.then(() => true);
  if (!(await Promise.race([stopped, sleep(STOP_MS, false, { ref: false })]))) {
    signalAll([-pid], 'SIGKILL');
  }
}

function build() {
  const { status } = spawnSync('corepack', ['pnpm', 'run', 'build:e2e'], {
    cwd: WEB,
    stdio: 'inherit',
  });
  if (status !== 0) process.exit(1);
}

/** Runs this script again where only loopback exists. Chrome's sandbox refuses root, so map the user back. */
async function runOnLoopback() {
  const user = [`--map-user=${process.getuid()}`, `--map-group=${process.getgid()}`];
  const command = [
    LOOPBACK,
    'unshare',
    '--user',
    ...user,
    process.execPath,
    ...process.argv.slice(1),
  ];
  const child = spawn('sh', command, {
    stdio: 'inherit',
    env: { ...process.env, [ISOLATED]: '1' },
  });
  for (const signal of Object.keys(SIGNAL_EXIT_CODES)) process.on(signal, () => child.kill(signal));
  const [code] = await once(child, 'close');
  return code ?? 1;
}

function startServer() {
  for (const name of ['API_URL', 'OIDC_ISSUER', 'LOCAL_OIDC_ISSUER']) {
    process.env[`BAUKIT_WEB_${name}`] = ORIGIN;
  }
  const config = ['--config', 'e2e/explore/vite.config.ts'];
  const address = ['--host', 'localhost', '--port', PORT, '--strictPort'];
  return start(
    'node_modules/.bin/vite',
    ['preview', ...config, ...address],
    ['ignore', 'ignore', 'inherit'],
  );
}

async function waitForServer(server) {
  const abort = new AbortController();
  void server.closed.then(() => abort.abort());
  const deadline = Date.now() + SERVER_START_MS;
  while (Date.now() < deadline && !abort.signal.aborted) {
    const ready = await fetch(ORIGIN).then(
      (response) => response.ok,
      () => false,
    );
    if (ready && !abort.signal.aborted) return;
    await sleep(POLL_MS);
  }
  throw new Error(`the server for ${ORIGIN} did not start`);
}

async function chromePath() {
  const { chromium } = await import('@playwright/test');
  const path = chromium.executablePath();
  if (existsSync(path)) return path;
  throw new Error('Chromium is missing; run `pnpm exec playwright install chromium` in web/');
}

function startBombadil(trace) {
  mkdirSync(dirname(resolve(WEB, trace)), { recursive: true });
  rmSync(resolve(WEB, trace), { force: true });
  const mode =
    options.replay === undefined
      ? ['--exit-on-violation', '--time-limit', options['time-limit']]
      : ['--reproduce', resolve(options.replay)];
  // The build pins every script with `integrity`, so instrumented scripts would not load.
  const browser = ['--headless', '--instrument-javascript='];
  const target = ['--output-path', trace, ORIGIN, 'e2e/explore/spec.ts'];
  return start(
    'node_modules/.bin/bombadil',
    ['browser', 'test', ...browser, ...mode, ...target],
    ['ignore', 'pipe', 'inherit'],
  );
}

function reportViolation(properties, trace) {
  console.error(`\nui-explore: violated ${[...properties].join(', ')}`);
  console.error(`  trace:  ${resolve(WEB, trace)}`);
  console.error(`  replay: cd ${WEB} && node scripts/ui-explore.mjs --replay ${trace}`);
}

async function runBombadil(bombadil, trace) {
  const violated = new Set();
  createInterface({ input: bombadil.stdout }).on('line', (line) => {
    console.log(line);
    const property = /^(\w+) was violated/.exec(line)?.[1];
    if (property !== undefined) violated.add(property);
  });
  const code = await bombadil.closed;
  if (code === VIOLATION) reportViolation(violated, trace);
  return code ?? 1;
}

async function explore() {
  process.env.CHROME = await chromePath();
  const temporary = mkdtempSync(join(tmpdir(), 'ui-explore-'));
  process.env.TMPDIR = temporary;
  const server = startServer();
  const interrupted = new Promise((settle) => {
    for (const signal of Object.keys(SIGNAL_EXIT_CODES)) process.on(signal, () => settle(signal));
  }).then((signal) => SIGNAL_EXIT_CODES[signal]);
  let bombadil;
  try {
    const started = await Promise.race([waitForServer(server), interrupted]);
    if (started !== undefined) return started;
    const trace = options.replay === undefined ? TRACE : REPLAY_TRACE;
    bombadil = startBombadil(trace);
    return await Promise.race([runBombadil(bombadil, trace), interrupted]);
  } finally {
    if (bombadil !== undefined) await stopBombadil(bombadil);
    signalAll([-server.pid], 'SIGKILL');
    stopProcessesUsing(temporary);
    rmSync(temporary, { recursive: true, force: true, maxRetries: 5 });
  }
}

async function main() {
  const isolated = process.env[ISOLATED] !== undefined;
  if (!isolated) build();
  const isolate = process.platform === 'linux' && process.env.BAUKIT_E2E_NETWORK_ISOLATION !== '0';
  return isolate && !isolated ? runOnLoopback() : explore();
}

process.exitCode = await main().catch((error) => {
  console.error(`ui-explore: ${error.message}`);
  return 1;
});
