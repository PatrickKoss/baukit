import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import vm from 'node:vm';

import { buildWorker, listBuildFiles } from './build-sw.mjs';

async function fixture(t, enabled) {
  const root = await mkdtemp(join(tmpdir(), 'baukit-worker-template-'));
  t.after(() => rm(root, { recursive: true }));
  await mkdir(join(root, 'web', 'scripts'), { recursive: true });
  await writeFile(
    join(root, 'baukit.toml'),
    `[capabilities]\nweb = true\npwa = ${enabled}\n\n[dependencies.baukit]\nsource = "registry"\n`,
  );
  return { root, webDirectory: join(root, 'web') };
}

test('the generated check is a no-op while PWA support is not selected', async (t) => {
  const { webDirectory } = await fixture(t, false);

  assert.equal(
    await buildWorker({ webDirectory, check: true }),
    'PWA capability is disabled; no worker artifact is expected.',
  );
});

test('the build copies the published worker and the check detects drift', async (t) => {
  const { root, webDirectory } = await fixture(t, true);
  const source = join(root, 'worker.js');
  const output = join(webDirectory, 'public', 'baukit-pwa-worker.js');
  await writeFile(source, 'globalThis.BaukitPwa = {};\n');
  const options = { webDirectory, check: false, resolveWorker: () => source };

  await buildWorker(options);
  assert.equal(await readFile(output, 'utf8'), 'globalThis.BaukitPwa = {};\n');
  await assert.doesNotReject(buildWorker({ ...options, check: true }));

  await writeFile(output, 'stale\n');
  await assert.rejects(buildWorker({ ...options, check: true }), /Worker artifact is stale/);
});

test('an Expo worker build requires an export and checks the deployed artifact', async (t) => {
  const { root, webDirectory } = await fixture(t, true);
  const source = join(root, 'worker.js');
  const output = join(webDirectory, 'dist', 'baukit-pwa-worker.js');
  await writeFile(source, 'globalThis.BaukitPwa = {};\n');
  const options = {
    webDirectory,
    outputDirectory: 'dist',
    check: false,
    resolveWorker: () => source,
  };

  await assert.rejects(buildWorker(options), /Web export is missing/);
  await mkdir(join(webDirectory, 'dist'));
  await writeFile(join(webDirectory, 'dist', 'index.html'), '<html></html>\n');
  await buildWorker(options);
  assert.equal(await readFile(output, 'utf8'), 'globalThis.BaukitPwa = {};\n');
  await assert.doesNotReject(buildWorker({ ...options, check: true }));

  await writeFile(output, 'stale\n');
  await assert.rejects(buildWorker({ ...options, check: true }), /Worker artifact is stale/);
});

async function builtSite(t) {
  const { root, webDirectory } = await fixture(t, true);
  await rm(join(root, 'baukit.toml'));
  const site = join(webDirectory, 'dist');
  await mkdir(join(site, 'assets'), { recursive: true });
  await mkdir(join(site, '_expo', 'static', 'js', 'web'), { recursive: true });
  await writeFile(join(site, 'index.html'), '<html></html>\n');
  await writeFile(join(site, 'sw.js'), 'startWorker();\n');
  await writeFile(join(site, 'baukit-pwa-worker.js'), '');
  await writeFile(join(site, 'assets', 'app-1a.js'), '');
  await writeFile(join(site, 'assets', 'app-1a.js.map'), '');
  await writeFile(join(site, 'assets', 'app-1a.css'), '');
  await writeFile(join(site, 'assets', 'photo-1a.png'), '');
  await writeFile(join(site, '_expo', 'static', 'js', 'web', '[id]-1a.js'), '');
  await writeFile(join(site, 'robots.js'), '');
  const options = { webDirectory, outputDirectory: 'dist', check: false };
  const readWorker = () => readFile(join(site, 'sw.js'), 'utf8');
  return { site, options, readWorker };
}

function listedBuild(worker) {
  const context = vm.createContext({ startWorker: () => undefined });
  vm.runInContext(worker, context);
  return JSON.parse(JSON.stringify(context.BaukitPwaBuild));
}

test('the built worker starts with the scripts and stylesheets of the build', async (t) => {
  const { options, readWorker } = await builtSite(t);

  await listBuildFiles(options);

  const worker = await readWorker();
  assert.deepEqual(listedBuild(worker).files, [
    '/_expo/static/js/web/[id]-1a.js',
    '/assets/app-1a.css',
    '/assets/app-1a.js',
  ]);
  assert.match(worker, /\nstartWorker\(\);\n$/);
});

test('a second run changes nothing, and another build gets another id', async (t) => {
  const { site, options, readWorker } = await builtSite(t);
  await listBuildFiles(options);
  const first = await readWorker();
  await listBuildFiles(options);
  assert.equal(await readWorker(), first);
  await assert.doesNotReject(listBuildFiles({ ...options, check: true }));

  await writeFile(join(site, 'index.html'), '<html lang="en"></html>\n');
  await assert.rejects(listBuildFiles({ ...options, check: true }), /files of another build/);
  await listBuildFiles(options);
  const second = await readWorker();
  assert.notEqual(listedBuild(second).id, listedBuild(first).id);
  assert.equal(second.split('BaukitPwaBuild').length, 2);
});

test('a build without a worker or without PWA support gets no list', async (t) => {
  const { site, options, readWorker } = await builtSite(t);
  await rm(join(site, 'baukit-pwa-worker.js'));
  await listBuildFiles(options);
  assert.equal(await readWorker(), 'startWorker();\n');

  const withoutWorker = await builtSite(t);
  await rm(join(withoutWorker.site, 'sw.js'));
  await assert.doesNotReject(listBuildFiles(withoutWorker.options));
});
