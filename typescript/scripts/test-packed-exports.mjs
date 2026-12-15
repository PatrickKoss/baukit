// Packs the package in the working directory and resolves every export with
// CommonJS `require` conditions, the way Jest resolves `@baukit/*` imports.
// `--load <subpath>` also loads that export with `require`, which Node 24 runs as require(esm).
import assert from 'node:assert/strict';
import { checkPackedSourceMaps } from './packed-source-maps.mjs';
import { execFileSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, sep } from 'node:path';
import { parseArgs } from 'node:util';

const { values } = parseArgs({
  options: {
    'esm-only': { type: 'string', multiple: true, default: [] },
    load: { type: 'string', multiple: true, default: [] },
  },
});
const esmOnlySubpaths = new Set(values['esm-only']);
const loadedSubpaths = values['load'];
const packageRoot = process.cwd();
const manifest = JSON.parse(await readFile(join(packageRoot, 'package.json'), 'utf8'));
const workDirectory = await mkdtemp(join(tmpdir(), 'baukit-packed-exports-'));

function pnpmCommand() {
  const pnpmCli = process.env['npm_execpath'];
  assert.ok(pnpmCli, 'run this through a pnpm script so npm_execpath is set');
  const isScript = /\.[cm]?js$/.test(pnpmCli);
  return isScript ? [process.execPath, [pnpmCli]] : [pnpmCli, []];
}

function pack(destination) {
  const [command, prefix] = pnpmCommand();
  execFileSync(
    command,
    [...prefix, 'pack', '--ignore-scripts', '--pack-destination', destination],
    {
      cwd: packageRoot,
      stdio: 'pipe',
    },
  );
}

// Unreleased `@baukit/*` siblings are not on npm yet, so install them from the workspace.
function workspaceOverrides(dependencies) {
  const packagesRoot = join(packageRoot, '..');
  return Object.fromEntries(
    Object.keys(dependencies)
      .filter((name) => name.startsWith('@baukit/'))
      .map((name) => [name, `file:${join(packagesRoot, name.slice('@baukit/'.length))}`]),
  );
}

async function installPacked() {
  pack(workDirectory);
  const archives = (await readdir(workDirectory)).filter((name) => name.endsWith('.tgz'));
  assert.equal(archives.length, 1, 'expected exactly one packed archive');
  const installed = join(workDirectory, 'node_modules', ...manifest.name.split('/'));
  await mkdir(installed, { recursive: true });
  execFileSync('tar', [
    '-xzf',
    join(workDirectory, archives[0]),
    '-C',
    installed,
    '--strip-components=1',
  ]);
  const dependencies =
    JSON.parse(await readFile(join(installed, 'package.json'), 'utf8')).dependencies ?? {};
  if (loadedSubpaths.length > 0 && Object.keys(dependencies).length > 0) {
    await writeFile(
      join(workDirectory, 'package.json'),
      JSON.stringify({ private: true, dependencies }),
    );
    await writeFile(
      join(workDirectory, 'pnpm-workspace.yaml'),
      `overrides: ${JSON.stringify(workspaceOverrides(dependencies))}\n`,
    );
    const [command, prefix] = pnpmCommand();
    execFileSync(
      command,
      [
        ...prefix,
        'install',
        '--prefer-offline',
        '--prod',
        '--ignore-scripts',
        '--no-lockfile',
        '--config.auto-install-peers=false',
      ],
      { cwd: workDirectory, stdio: 'pipe' },
    );
  }
  return installed;
}

function specifier(subpath) {
  return subpath === '.' ? manifest.name : `${manifest.name}/${subpath.slice('./'.length)}`;
}

try {
  const installed = await installPacked();
  await checkPackedSourceMaps(installed);
  const consumerRequire = createRequire(join(workDirectory, 'consumer.cjs'));
  const subpaths = Object.keys(manifest.exports);
  for (const subpath of esmOnlySubpaths) {
    assert.ok(subpaths.includes(subpath), `--esm-only ${subpath} is not an export`);
    assert.throws(() => consumerRequire.resolve(specifier(subpath)), {
      code: 'ERR_PACKAGE_PATH_NOT_EXPORTED',
    });
  }
  const requirable = subpaths.filter((subpath) => !esmOnlySubpaths.has(subpath));
  for (const subpath of requirable) {
    const resolved = consumerRequire.resolve(specifier(subpath));
    assert.ok(resolved.startsWith(installed + sep), `${subpath} resolved outside the package`);
    assert.ok(existsSync(resolved), `${subpath} resolves to a file missing from the archive`);
  }
  const cssSubpaths = subpaths.filter((subpath) => subpath.endsWith('.css'));
  if (cssSubpaths.length > 0) {
    const consumer = join(workDirectory, 'consumer.mts');
    await writeFile(
      consumer,
      cssSubpaths.map((subpath) => `import '${specifier(subpath)}';`).join('\n'),
    );
    const packageRequire = createRequire(join(packageRoot, 'package.json'));
    execFileSync(
      process.execPath,
      [
        packageRequire.resolve('typescript/bin/tsc'),
        '--noEmit',
        '--strict',
        '--skipLibCheck',
        '--module',
        'NodeNext',
        '--moduleResolution',
        'NodeNext',
        '--noUncheckedSideEffectImports',
        consumer,
      ],
      { stdio: 'pipe', cwd: workDirectory },
    );
  }
  for (const subpath of loadedSubpaths) {
    assert.ok(requirable.includes(subpath), `--load ${subpath} is not a requirable export`);
    const loaded = consumerRequire(specifier(subpath));
    assert.ok(Object.keys(loaded).length > 0, `${subpath} loaded without exports`);
  }
  console.log(
    `${manifest.name}: ${requirable.length} export(s) resolve under require conditions from the packed archive, ${loadedSubpaths.length} load with require.`,
  );
} finally {
  await rm(workDirectory, { recursive: true, force: true });
}
