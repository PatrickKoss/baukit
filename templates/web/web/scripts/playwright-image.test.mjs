import assert from 'node:assert/strict';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { chmod, copyFile, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';

const script = new URL('./playwright-image.sh', import.meta.url);
const productScripts = new URL('../../scripts/', import.meta.url);

async function checkout(
  t,
  { version = '1.66.1', securityOptions = '["name=seccomp"]', cpus = 16 } = {},
) {
  const root = await mkdtemp(join(tmpdir(), 'baukit-playwright-image-'));
  t.after(() => rm(root, { recursive: true }));
  const web = join(root, 'web');
  const playwright = join(web, 'node_modules', '@playwright', 'test');
  await mkdir(join(web, 'scripts'), { recursive: true });
  await mkdir(playwright, { recursive: true });
  await copyFile(script, join(web, 'scripts', 'playwright-image.sh'));
  await mkdir(join(root, 'scripts'));
  for (const file of ['docker-retry.sh', 'playwright-pins.txt']) {
    await copyFile(new URL(file, productScripts), join(root, 'scripts', file));
  }
  await writeFile(
    join(playwright, 'package.json'),
    `{\n  "version": "${version}",\n  "main": "cli.js"\n}\n`,
  );
  const bin = join(root, 'bin');
  await mkdir(bin);
  await writeFile(
    join(bin, 'docker'),
    `#!/bin/sh\nif [ "$1" = info ]; then echo '${cpus} ${securityOptions}'; exit 0; fi\n[ "$1" != image ] || exit \${IMAGE_MISSING:-0}
if [ "$1" = pull ]; then
  echo pull >> "${join(root, 'pulls')}"
  [ "$(wc -l < "${join(root, 'pulls')}")" -gt 1 ] || { echo "$PULL_FAILURE" >&2; exit 1; }
  exit 0
fi
printf '%s\\0' "$@" > "${join(root, 'docker-arguments')}"
while [ "\${1#*@sha256:}" = "$1" ]; do shift; done; shift; exec "$@"\n`,
  );
  await chmod(join(bin, 'docker'), 0o755);
  await writeFile(
    join(playwright, 'cli.js'),
    `console.log(JSON.stringify(process.argv.slice(2)));
if (process.env.CLI_SUMMARY) process.on('exit', () => console.error(process.env.CLI_SUMMARY));
if (process.env.CLI_HANGS) setInterval(() => {}, 1000);
else process.exit(Number(process.env.CLI_STATUS ?? 0));
`,
  );
  const cgroupRoot = join(root, 'cgroup');
  await mkdir(cgroupRoot);
  const command = (args, env) => [
    'sh',
    [join(web, 'scripts', 'playwright-image.sh'), ...args],
    {
      env: { PATH: `${bin}:${process.env.PATH}`, BAUKIT_CGROUP_ROOT: cgroupRoot, ...env },
      cwd: web,
    },
  ];
  const run = (args, env = {}) => {
    const [file, parameters, options] = command(args, env);
    return spawnSync(file, parameters, { ...options, encoding: 'utf8' });
  };
  const start = (args, env = {}) => {
    const [file, parameters, options] = command(args, env);
    return spawn(file, parameters, { ...options, detached: true });
  };
  const dockerArguments = async () =>
    (await readFile(join(root, 'docker-arguments'), 'utf8')).split('\0').slice(0, -1);
  return { root, web, run, start, dockerArguments, cgroupRoot };
}

test('pulls an absent image, again after a reset connection but not when it is missing', async (t) => {
  for (const [PULL_FAILURE, status, pulls] of [
    ['read tcp 10.0.0.2:4->10.0.0.3:443: read: connection reset by peer', 0, 2],
    ['manifest unknown: manifest unknown', 1, 1],
  ]) {
    const { root, run } = await checkout(t);
    const env = { IMAGE_MISSING: '1', PULL_FAILURE, DOCKER_RETRY_DELAY_SECONDS: '0' };
    const result = run(['test'], env);
    assert.equal(result.status, status, result.stderr);
    assert.equal(await readFile(join(root, 'pulls'), 'utf8'), 'pull\n'.repeat(pulls));
  }
});

test('runs the Playwright CLI in the pinned image without a network', async (t) => {
  const { root, web, run, dockerArguments } = await checkout(t);
  const report = join(root, 'gate', 'counts', 'playwright.json');
  const { stdout } = run(['test', '--grep', 'two words'], { PLAYWRIGHT_JSON_OUTPUT_FILE: report });
  const args = await dockerArguments();
  const image = args.findIndex((arg) =>
    arg.startsWith('mcr.microsoft.com/playwright:v1.66.1-noble@sha256:'),
  );
  assert.deepEqual(args.slice(-3), ['test', '--grep', 'two words']);
  assert.deepEqual(JSON.parse(stdout), ['test', '--grep', 'two words']);
  const options = args.slice(0, image);
  assert.equal(options[0], 'run');
  assert.ok(options.includes('--shm-size=512m'));
  assert.ok(!options.includes('--ipc=host'));
  assert.ok(options.includes('--cpus=16'));
  assert.ok(options.includes('--network') && options[options.indexOf('--network') + 1] === 'none');
  assert.ok(options.includes(`${root}:${root}`));
  assert.ok(options.includes(`${join(root, 'gate', 'counts')}:${join(root, 'gate', 'counts')}`));
  assert.equal(options[options.indexOf('--workdir') + 1], web);
  assert.ok(options.includes('PLAYWRIGHT_JSON_OUTPUT_FILE'));
  assert.equal(options[options.indexOf('--user') + 1], `${process.getuid()}:${process.getgid()}`);
});

test('runs as root in the container under rootless Docker, which is the calling user', async (t) => {
  const { run, dockerArguments } = await checkout(t, {
    securityOptions: '["name=seccomp","name=rootless","name=cgroupns"]',
  });
  run(['test']);
  const args = await dockerArguments();
  assert.equal(args[args.indexOf('--user') + 1], '0:0');
});

test('refuses an image of another Playwright version', async (t) => {
  const { run } = await checkout(t, { version: '1.62.0' });
  const { status, stderr } = run(['test']);
  assert.equal(status, 1);
  assert.match(stderr, /@playwright\/test is 1\.62\.0, but the image is/);
});

const optionValue = (args, option) =>
  args.includes(option) ? args[args.indexOf(option) + 1] : undefined;

test("limits the container's memory to the gate's limit for the step, swap included", async (t) => {
  const { run, dockerArguments } = await checkout(t);
  run(['test'], { BAUKIT_GATE_MEMORY_BYTES: '10737418240' });
  const args = await dockerArguments();
  assert.equal(optionValue(args, '--memory'), '10737418240');
  assert.equal(optionValue(args, '--memory-swap'), '10737418240');
});

test("falls back to the memory.max of the caller's cgroup, and to no limit without one", async (t) => {
  const { run, dockerArguments, cgroupRoot } = await checkout(t);
  const cgroup = execFileSync('sed', ['-n', 's/^0:://p', '/proc/self/cgroup'], {
    encoding: 'utf8',
  }).trim();
  await mkdir(join(cgroupRoot, cgroup), { recursive: true });
  for (const [limit, expected] of [
    ['2147483648', '2147483648'],
    ['max', undefined],
  ]) {
    await writeFile(join(cgroupRoot, cgroup, 'memory.max'), `${limit}\n`);
    run(['test']);
    assert.equal(optionValue(await dockerArguments(), '--memory'), expected);
  }
  await rm(join(cgroupRoot, cgroup, 'memory.max'));
  run(['test']);
  assert.equal(optionValue(await dockerArguments(), '--memory'), undefined);
});

test('caps CPUs from BAUKIT_PLAYWRIGHT_CPUS or E2E_WORKERS and forwards cgroup-parent when set', async (t) => {
  const { run, dockerArguments } = await checkout(t);
  run(['test'], { E2E_WORKERS: '3', BAUKIT_DOCKER_CGROUP_PARENT: 'compute.slice' });
  let args = await dockerArguments();
  assert.ok(args.includes('--cpus=6'));
  assert.equal(optionValue(args, '--cgroup-parent'), 'compute.slice');

  run(['test'], { E2E_WORKERS: '3', BAUKIT_PLAYWRIGHT_CPUS: '4' });
  args = await dockerArguments();
  assert.ok(args.includes('--cpus=4'));
  assert.equal(optionValue(args, '--cgroup-parent'), undefined);
});

test('limits processes and CPUs by the workers of the run, and by 8 when it cannot tell', async (t) => {
  const { run, dockerArguments } = await checkout(t, { cpus: 32 });
  for (const [args, env, pids, cpus] of [
    [['test'], { E2E_WORKERS: '1' }, 768, '2'],
    [['test'], { E2E_WORKERS: '4' }, 2304, '8'],
    [['test', '--workers=8'], { E2E_WORKERS: '2' }, 4352, '16'],
    [['test', '--workers', '3'], {}, 1792, '6'],
    [['test', '-j', '3'], {}, 1792, '6'],
    [['test', '-j3'], {}, 1792, '6'],
    [['test'], {}, 4352, '16'],
    [['test', '--workers=50%'], { E2E_WORKERS: '1' }, 4352, '16'],
  ]) {
    run(args, env);
    const options = await dockerArguments();
    const label = `${args.join(' ')} ${JSON.stringify(env)}`;
    assert.ok(options.includes(`--pids-limit=${pids}`), label);
    assert.ok(options.includes(`--cpus=${cpus}`), label);
  }
});

test('asks for no more CPUs than the Docker host has, unless they are set explicitly', async (t) => {
  const { run, dockerArguments } = await checkout(t, { cpus: 8 });
  for (const [args, env, cpus] of [
    [['test', '--workers=16'], {}, '8'],
    [['test'], { E2E_WORKERS: '16' }, '8'],
    [['test'], { E2E_WORKERS: '16', BAUKIT_PLAYWRIGHT_CPUS: '12' }, '12'],
  ]) {
    run(args, env);
    const options = await dockerArguments();
    assert.ok(options.includes(`--cpus=${cpus}`), `${args.join(' ')} ${JSON.stringify(env)}`);
    assert.ok(options.includes('--pids-limit=8448'));
  }
});

const reachedLimit = /reached its limit of 1280 processes and threads/gu;

test('names the process limit below the output of a run that reached it, and keeps the exit status', async (t) => {
  const { run, cgroupRoot } = await checkout(t);
  const env = { E2E_WORKERS: '2', CLI_STATUS: '3', CLI_SUMMARY: '1 failed' };
  for (const [events, reports] of [
    ['max 7\n', 1],
    ['max 0\n', 0],
  ]) {
    await writeFile(join(cgroupRoot, 'pids.events'), events);
    const { status, stderr } = run(['test'], env);
    assert.equal(status, 3);
    const [, belowSummary] = stderr.split('1 failed\n');
    assert.equal([...belowSummary.matchAll(reachedLimit)].length, reports, stderr);
  }
  await rm(join(cgroupRoot, 'pids.events'));
  const { status, stderr } = run(['test'], env);
  assert.equal(status, 3);
  assert.equal(stderr, '1 failed\n');
});

test(
  'names the process limit while the run still hangs, and again when it ends',
  { timeout: 30_000 },
  async (t) => {
    const { start, cgroupRoot } = await checkout(t);
    const events = join(cgroupRoot, 'pids.events');
    await writeFile(events, 'max 0\n');
    const child = start(['test'], { E2E_WORKERS: '2', CLI_HANGS: '1' });
    t.after(() => {
      if (child.exitCode === null) process.kill(-child.pid, 'SIGKILL');
    });
    await once(child.stdout, 'data');
    await writeFile(events, 'max 1\n');
    let stderr = '';
    child.stderr.on('data', (chunk) => {
      stderr += String(chunk);
    });
    await once(child.stderr, 'data');
    assert.equal(child.exitCode, null);
    assert.equal([...stderr.matchAll(reachedLimit)].length, 1, stderr);
    process.kill(-child.pid, 'SIGTERM');
    const [status] = await once(child, 'close');
    assert.equal(status, 143);
    assert.equal([...stderr.matchAll(reachedLimit)].length, 2, stderr);
  },
);
