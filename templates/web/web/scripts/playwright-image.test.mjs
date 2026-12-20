import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { chmod, copyFile, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';

const script = new URL('./playwright-image.sh', import.meta.url);

async function checkout(t, { version = '1.66.0', securityOptions = '["name=seccomp"]' } = {}) {
  const root = await mkdtemp(join(tmpdir(), 'baukit-playwright-image-'));
  t.after(() => rm(root, { recursive: true }));
  const web = join(root, 'web');
  const playwright = join(web, 'node_modules', '@playwright', 'test');
  await mkdir(join(web, 'scripts'), { recursive: true });
  await mkdir(playwright, { recursive: true });
  await copyFile(script, join(web, 'scripts', 'playwright-image.sh'));
  await writeFile(join(playwright, 'package.json'), `{\n  "version": "${version}",\n}\n`);
  const bin = join(root, 'bin');
  await mkdir(bin);
  await writeFile(
    join(bin, 'docker'),
    `#!/bin/sh\nif [ "$1" = info ]; then echo '${securityOptions}'; exit 0; fi\nprintf '%s\\n' "$@" > "${join(root, 'docker-arguments')}"\n`,
  );
  await chmod(join(bin, 'docker'), 0o755);
  const cgroupRoot = join(root, 'cgroup');
  const run = (args, env = {}) =>
    execFileSync('sh', [join(web, 'scripts', 'playwright-image.sh'), ...args], {
      env: { PATH: `${bin}:${process.env.PATH}`, BAUKIT_CGROUP_ROOT: cgroupRoot, ...env },
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
    });
  const dockerArguments = async () =>
    (await readFile(join(root, 'docker-arguments'), 'utf8')).trimEnd().split('\n');
  return { root, web, run, dockerArguments, cgroupRoot };
}

test('runs the Playwright CLI in the pinned image without a network', async (t) => {
  const { root, web, run, dockerArguments } = await checkout(t);
  const report = join(root, 'gate', 'counts', 'playwright.json');
  run(['test', '--grep', 'two words'], { PLAYWRIGHT_JSON_OUTPUT_FILE: report });
  const args = await dockerArguments();
  const image = args.findIndex((arg) =>
    arg.startsWith('mcr.microsoft.com/playwright:v1.66.0-noble@sha256:'),
  );
  assert.deepEqual(args.slice(image + 1), [
    'node',
    'node_modules/@playwright/test/cli.js',
    'test',
    '--grep',
    'two words',
  ]);
  const options = args.slice(0, image);
  assert.equal(options[0], 'run');
  assert.ok(options.includes('--shm-size=512m'));
  assert.ok(!options.includes('--ipc=host'));
  assert.ok(options.includes('--pids-limit=512'));
  assert.ok(options.includes('--cpus=2'));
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
  assert.throws(() => run(['test']), /@playwright\/test is 1\.62\.0, but the image is/);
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
  assert.ok(args.includes('--cpus=3'));
  assert.equal(optionValue(args, '--cgroup-parent'), 'compute.slice');

  run(['test'], { E2E_WORKERS: '3', BAUKIT_PLAYWRIGHT_CPUS: '4' });
  args = await dockerArguments();
  assert.ok(args.includes('--cpus=4'));
  assert.equal(optionValue(args, '--cgroup-parent'), undefined);
});
