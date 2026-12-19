// Packs the package in the working directory (or reuses `--archive` / `--shared-node-modules`)
// and resolves every export with CommonJS `require` conditions, the way Jest resolves `@baukit/*`
// imports. `--load <subpath>` also loads that export with `require`, which Node 24 runs as
// require(esm).
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, realpathSync } from 'node:fs';
import { mkdir, mkdtemp, readFile, readdir, rm, symlink, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join, resolve, sep } from 'node:path';
import { parseArgs } from 'node:util';
import { checkPackedSourceMaps } from './packed-source-maps.mjs';

const { values } = parseArgs({
  options: {
    'esm-only': { type: 'string', multiple: true, default: [] },
    load: { type: 'string', multiple: true, default: [] },
    archive: { type: 'string' },
    'shared-node-modules': { type: 'string' },
  },
});
const esmOnlySubpaths = new Set(values['esm-only']);
const loadedSubpaths = values['load'];
const prepackedArchive = values['archive'] === undefined ? undefined : resolve(values['archive']);
const sharedRoot =
  values['shared-node-modules'] === undefined
    ? undefined
    : realpathSync(resolve(values['shared-node-modules']));
const packageRoot = process.cwd();
const manifest = JSON.parse(await readFile(join(packageRoot, 'package.json'), 'utf8'));
const workDirectory = realpathSync(await mkdtemp(join(tmpdir(), 'baukit-packed-exports-')));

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

function resolveLocalDependency(name) {
  if (name.startsWith('@baukit/')) {
    const sibling = join(packageRoot, '..', name.slice('@baukit/'.length));
    if (existsSync(join(sibling, 'package.json'))) return realpathSync(sibling);
  }
  let current = packageRoot;
  for (;;) {
    const candidate = join(current, 'node_modules', ...name.split('/'));
    if (existsSync(join(candidate, 'package.json'))) return realpathSync(candidate);
    const parent = dirname(current);
    if (parent === current) return undefined;
    current = parent;
  }
}

async function linkLocalDependencies(dependencies, targetNodeModules) {
  const resolved = Object.keys(dependencies).map((name) => [name, resolveLocalDependency(name)]);
  if (resolved.some(([, target]) => target === undefined)) return false;
  for (const [name, target] of resolved) {
    const destination = join(targetNodeModules, ...name.split('/'));
    if (existsSync(destination)) continue;
    await mkdir(dirname(destination), { recursive: true });
    await symlink(target, destination, 'dir');
  }
  return true;
}

async function installPacked() {
  if (sharedRoot !== undefined) {
    const installed = join(sharedRoot, 'node_modules', ...manifest.name.split('/'));
    assert.ok(existsSync(installed), `${manifest.name} is missing from ${sharedRoot}/node_modules`);
    return { installed, consumerRoot: sharedRoot };
  }
  let archivePath = prepackedArchive;
  if (archivePath === undefined) {
    pack(workDirectory);
    const archives = (await readdir(workDirectory)).filter((name) => name.endsWith('.tgz'));
    assert.equal(archives.length, 1, 'expected exactly one packed archive');
    archivePath = join(workDirectory, archives[0]);
  }
  const installed = join(workDirectory, 'node_modules', ...manifest.name.split('/'));
  await mkdir(installed, { recursive: true });
  execFileSync('tar', ['-xzf', archivePath, '-C', installed, '--strip-components=1']);
  const dependencies =
    JSON.parse(await readFile(join(installed, 'package.json'), 'utf8')).dependencies ?? {};
  if (loadedSubpaths.length > 0 && Object.keys(dependencies).length > 0) {
    const linked = await linkLocalDependencies(dependencies, join(workDirectory, 'node_modules'));
    if (!linked) {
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
  }
  return { installed, consumerRoot: workDirectory };
}

function specifier(subpath) {
  return subpath === '.' ? manifest.name : `${manifest.name}/${subpath.slice('./'.length)}`;
}

let cssWorkDirectory;
try {
  const { installed, consumerRoot } = await installPacked();
  await checkPackedSourceMaps(installed);
  const consumerRequire = createRequire(join(consumerRoot, 'consumer.cjs'));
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
    cssWorkDirectory = await mkdtemp(join(consumerRoot, '.css-check-'));
    const consumer = join(cssWorkDirectory, 'consumer.mts');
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
      { stdio: 'pipe', cwd: cssWorkDirectory },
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
  if (cssWorkDirectory !== undefined) {
    await rm(cssWorkDirectory, { recursive: true, force: true });
  }
  await rm(workDirectory, { recursive: true, force: true });
}
