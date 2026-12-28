import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { randomInt } from 'node:crypto';
import { once } from 'node:events';
import {
  chmodSync,
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { afterEach, beforeEach, test } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const RUNNER = join(dirname(fileURLToPath(import.meta.url)), 'ui-explore.mjs');
const WEB = dirname(dirname(RUNNER));
const WAIT_MS = 20_000;
const POLL_MS = 20;
const PORTS_OUTSIDE_THE_EPHEMERAL_RANGE = [20_000, 30_000];

const VITE = `
import { writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
if (process.env.FAKE_VITE === 'fails') process.exit(1);
writeFileSync('vite.pid', String(process.pid));
const port = Number(process.argv[process.argv.indexOf('--port') + 1]);
const reply = (response) => response.writeHead(process.env.FAKE_VITE === 'refuses' ? 503 : 200).end('ok');
const host = process.argv[process.argv.indexOf('--host') + 1];
const hostsFileRanksIpv6First = host === 'localhost' ? '::1' : host;
createServer((_request, response) => reply(response)).listen(port, hostsFileRanksIpv6First);
`;
// Like Bombadil, it starts Chrome in a process group of its own and leaves it running on SIGTERM.
const BOMBADIL = `
import { spawn } from 'node:child_process';
import { appendFileSync, readFileSync, writeFileSync } from 'node:fs';
const profile = process.env.TMPDIR + '/chrome_user_data';
const forever = 'setInterval(() => {}, 1000)';
const chrome = spawn(process.execPath, ['-e', forever, profile], { detached: true, stdio: 'ignore' });
writeFileSync('chrome.pid', String(chrome.pid));
writeFileSync('bombadil.displays', JSON.stringify([process.env.DISPLAY, process.env.WAYLAND_DISPLAY]));
writeFileSync('bombadil.args', process.argv.slice(2).join(' '));
appendFileSync('bombadil.starts', 'x');
const starts = readFileSync('bombadil.starts', 'utf8').length;
const code = process.env.FAKE_BOMBADIL;
if (starts <= Number(process.env.FAKE_TIMEOUTS ?? 0)) {
  if (process.env.FAKE_ACTION) console.log('00:00.000 Waiting');
  console.error('Error: driver error: ' + process.env.FAKE_ERROR);
  process.exit(1);
}
console.log('noRawValues was violated:');
if (code === 'hangs') {
  process.on('SIGINT', () => {});
  setInterval(() => {}, 1000);
} else if (code === 'runs') setInterval(() => {}, 1000);
else {
  const step = (action) => console.log('00:01.250 ' + action);
  for (let real = 0; real < Number(process.env.FAKE_REAL_STEPS ?? 150); real += 1) step('Scrolling down');
  for (let waits = 0; waits < 500; waits += 1) step('Waiting');
  chrome.unref();
  process.exitCode = Number(code);
}
`;
const PLAYWRIGHT = 'export const chromium = { executablePath: () => process.execPath };';

let product;

function write(path, contents) {
  mkdirSync(dirname(join(product, path)), { recursive: true });
  writeFileSync(join(product, path), contents);
}

function writeProgram(path, contents) {
  write(path, `#!/usr/bin/env node\n${contents}`);
  chmodSync(join(product, path), 0o755);
}

beforeEach(() => {
  product = mkdtempSync(join(tmpdir(), 'ui-explore-test-'));
  write('web/package.json', '{ "type": "module" }');
  cpSync(RUNNER, join(product, 'web/scripts/ui-explore.mjs'));
  writeProgram('web/node_modules/.bin/vite', VITE);
  writeProgram('web/node_modules/.bin/bombadil', BOMBADIL);
  write('web/node_modules/package.json', '{ "type": "module" }');
  write('web/node_modules/@playwright/test/package.json', '{ "type": "module", "main": "i.js" }');
  write('web/node_modules/@playwright/test/i.js', PLAYWRIGHT);
  write('bin/corepack', '#!/bin/sh\nexit "${FAKE_BUILD:-0}"\n');
  chmodSync(join(product, 'bin/corepack'), 0o755);
});

afterEach(() => {
  rmSync(product, { recursive: true, force: true });
});

async function freePort() {
  for (;;) {
    const port = randomInt(...PORTS_OUTSIDE_THE_EPHEMERAL_RANGE);
    const server = createServer().listen(port, '127.0.0.1');
    const free = await once(server, 'listening').then(
      () => true,
      () => false,
    );
    if (!free) continue;
    server.close();
    await once(server, 'close');
    return String(port);
  }
}

async function start(env, args = []) {
  const child = spawn(process.execPath, [join(product, 'web/scripts/ui-explore.mjs'), ...args], {
    env: {
      ...process.env,
      PATH: `${join(product, 'bin')}:${process.env.PATH}`,
      BAUKIT_E2E_NETWORK_ISOLATION: '0',
      E2E_WEB_PORT: await freePort(),
      UI_EXPLORE_STOP_MS: '200',
      ...env,
    },
  });
  const run = { child, stderr: '' };
  child.stderr.on('data', (chunk) => (run.stderr += chunk));
  child.stdout.resume();
  run.exit = once(child, 'close').then(([code]) => code);
  return run;
}

function isRunning(program) {
  const pid = Number(readFileSync(join(product, 'web', `${program}.pid`), 'utf8'));
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

async function waitFor(condition) {
  const deadline = Date.now() + WAIT_MS;
  while (!condition()) {
    assert.ok(Date.now() < deadline, 'timed out');
    await sleep(POLL_MS);
  }
}

async function assertNothingRuns() {
  await waitFor(() => !isRunning('vite') && !isRunning('chrome'));
}

test('a violation exits 2 and names the property, the trace and the inspect command', async () => {
  const run = await start({ FAKE_BOMBADIL: '2' });

  assert.equal(await run.exit, 2);
  assert.match(run.stderr, /violated noRawValues/);
  assert.match(run.stderr, /trace: .*web\/reports\/ui-explore\/trace/);
  assert.match(run.stderr, /bombadil browser inspect reports\/ui-explore\/trace/);
  await assertNothingRuns();
});

for (const code of [0, 1]) {
  test(`exits ${code} when Bombadil does, and stops the server and Chrome`, async () => {
    const run = await start({ FAKE_BOMBADIL: String(code) });

    assert.equal(await run.exit, code);
    assert.doesNotMatch(run.stderr, /violated/);
    await assertNothingRuns();
  });
}

test('the browser opens the address on which the server listens', async () => {
  const port = await freePort();
  const run = await start({ FAKE_BOMBADIL: '0', E2E_WEB_PORT: port });

  assert.equal(await run.exit, 0, run.stderr);
  const args = readFileSync(join(product, 'web/bombadil.args'), 'utf8').split(' ');
  assert.ok(args.includes(`http://127.0.0.1:${port}`), args.join(' '));
});

test('the browser sees no display', async () => {
  const run = await start({ FAKE_BOMBADIL: '0', DISPLAY: ':0', WAYLAND_DISPLAY: 'wayland-0' });

  assert.equal(await run.exit, 0);
  assert.equal(readFileSync(join(product, 'web/bombadil.displays'), 'utf8'), '[null,null]');
});

const START_BUDGET_COVERING_NODE_STARTUP_MS = '5000';

test('a server that refuses exits 1 with its last answer', async () => {
  const run = await start({
    FAKE_VITE: 'refuses',
    UI_EXPLORE_START_MS: START_BUDGET_COVERING_NODE_STARTUP_MS,
  });
  assert.equal(await run.exit, 1);
  assert.match(run.stderr, /did not start \(last answer: status 503\)/);
});

for (const [signal, code] of [
  ['SIGINT', 130],
  ['SIGTERM', 143],
]) {
  for (const bombadil of ['runs', 'hangs']) {
    test(`${signal} stops everything while Bombadil ${bombadil}`, async () => {
      const run = await start({ FAKE_BOMBADIL: bombadil });
      await waitFor(() => existsSync(join(product, 'web/bombadil.args')));

      run.child.kill(signal);

      assert.equal(await run.exit, code);
      await assertNothingRuns();
    });
  }
}

const NO_SCREENSHOT = 'timed out waiting for response for Page.captureScreenshot';

for (const [title, env, starts, exit] of [
  ['restarts Bombadil when the first screenshot times out', { FAKE_TIMEOUTS: '2' }, 3, 0],
  ['gives up after two restarts', { FAKE_TIMEOUTS: '9' }, 3, 1],
  ['does not restart after an action ran', { FAKE_TIMEOUTS: '9', FAKE_ACTION: '1' }, 1, 1],
  ['does not restart on another error', { FAKE_TIMEOUTS: '9', FAKE_ERROR: 'no spec' }, 1, 1],
]) {
  test(title, async () => {
    const run = await start({ FAKE_BOMBADIL: '0', FAKE_ERROR: NO_SCREENSHOT, ...env });

    assert.equal(await run.exit, exit, run.stderr);
    assert.equal(readFileSync(join(product, 'web/bombadil.starts'), 'utf8').length, starts);
    assert.equal(run.stderr.match(/restart \d of 2/g)?.length ?? 0, starts - 1);
    assert.equal(run.stderr.match(/Error: driver error/g)?.length ?? 0, exit === 0 ? 2 : starts);
    await assertNothingRuns();
  });
}

test('stops Chrome on a host whose process list is longer than 1 MiB', async () => {
  const idle = ['-e', 'setInterval(() => {}, 1000)', 'x'.repeat(120_000)];
  const others = Array.from({ length: 10 }, () => spawn(process.execPath, idle));
  try {
    const run = await start({ FAKE_BOMBADIL: '0' });
    assert.equal(await run.exit, 0, run.stderr);
    await assertNothingRuns();
  } finally {
    for (const other of others) other.kill('SIGKILL');
  }
});

for (const [timeLimit, realSteps, exit] of [
  ['60s', 149, 1],
  ['60s', 150, 0],
  ['2m', 299, 1],
  ['2m', 300, 0],
]) {
  test(`a run of ${timeLimit} with ${realSteps} steps besides waits exits ${exit}`, async () => {
    const env = { FAKE_BOMBADIL: '0', FAKE_REAL_STEPS: String(realSteps) };
    const run = await start(env, ['--time-limit', timeLimit]);

    assert.equal(await run.exit, exit, run.stderr);
    const complaint = `only ${realSteps} steps besides 500 waits in ${timeLimit}`;
    assert.equal(run.stderr.includes(complaint), exit === 1, run.stderr);
  });
}

test('a violation keeps its exit code in a run with few steps', async () => {
  const run = await start({ FAKE_BOMBADIL: '2', FAKE_REAL_STEPS: '1' });
  assert.equal(await run.exit, 2);
});

test('refuses a time limit without a unit', async () => {
  const run = await start({ FAKE_BOMBADIL: '0' }, ['--time-limit', '60']);
  assert.equal(await run.exit, 1);
  assert.match(run.stderr, /--time-limit must be a number with s, m, h or d/);
});

const onIntelMac = process.platform === 'darwin' && process.arch === 'x64';
const needsBombadil = {
  skip: onIntelMac && 'Bombadil has no build for Macs with an Intel processor',
};

function loadSpec(spec) {
  const chromeStandIn = join(product, 'chrome');
  writeFileSync(chromeStandIn, '#!/bin/sh\n: > "$0.started"\n');
  chmodSync(chromeStandIn, 0o755);
  const args = ['browser', 'test', '--output-path', join(product, 'trace'), 'http://localhost'];
  const { stderr } = spawnSync(join(WEB, 'node_modules/.bin/bombadil'), [...args, spec], {
    cwd: WEB,
    encoding: 'utf8',
    env: { ...process.env, CHROME: chromeStandIn, TMPDIR: product },
  });
  return { loaded: existsSync(`${chromeStandIn}.started`), stderr };
}

test('Bombadil loads e2e/explore/spec.ts', needsBombadil, () => {
  const { loaded, stderr } = loadSpec('e2e/explore/spec.ts');
  assert.ok(loaded, stderr);
});

test('Bombadil does not load a spec that throws', needsBombadil, () => {
  const scope = 'node_modules/@antithesishq';
  symlinkSync(join(WEB, scope), join(product, 'web', scope));
  write('web/broken.ts', "throw new Error('broken spec');");

  const { loaded, stderr } = loadSpec(join(product, 'web/broken.ts'));
  assert.equal(loaded, false);
  assert.match(stderr, /broken spec/);
});

test('passes the time limit on', async () => {
  const run = await start({ FAKE_BOMBADIL: '0' }, ['--time-limit', '5s']);
  await run.exit;

  const args = readFileSync(join(product, 'web/bombadil.args'), 'utf8');
  assert.match(args, /--exit-on-violation --time-limit 5s/);
});

test('a failed build or a server that does not start exits 1', async () => {
  assert.equal(await (await start({ FAKE_BUILD: '1' })).exit, 1);

  const run = await start({ FAKE_VITE: 'fails' });
  assert.equal(await run.exit, 1);
  assert.match(run.stderr, /did not start \(it ended\)/);
});
