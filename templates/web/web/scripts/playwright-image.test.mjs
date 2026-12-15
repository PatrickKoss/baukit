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
  const run = (args, env = {}) =>
    execFileSync('sh', [join(web, 'scripts', 'playwright-image.sh'), ...args], {
      env: { PATH: `${bin}:${process.env.PATH}`, ...env },
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
    });
  const dockerArguments = async () =>
    (await readFile(join(root, 'docker-arguments'), 'utf8')).trimEnd().split('\n');
  return { root, web, run, dockerArguments };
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
