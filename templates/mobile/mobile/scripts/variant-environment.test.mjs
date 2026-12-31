import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import {
  copyFile,
  mkdir,
  mkdtemp,
  readdir,
  readFile,
  rm,
  symlink,
  writeFile,
} from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { basename, dirname, join } from 'node:path';
import { test } from 'node:test';
import { parseEnv, promisify } from 'node:util';

import { VARIANT_PUBLIC_INPUTS } from '../src/product.ts';

const run = promisify(execFile);
const mobileRoot = join(import.meta.dirname, '..');
const require = createRequire(import.meta.url);
const packageFile = (name, ...path) =>
  join(dirname(require.resolve(`${name}/package.json`)), ...path);
const expoCli = packageFile('expo', 'bin', 'cli');
const nativeConfigScript = packageFile('expo-constants', 'scripts', 'getAppConfig.js');
const exampleEnv = parseEnv(await readFile(join(mobileRoot, '.env.example'), 'utf8'));
const textInputs = VARIANT_PUBLIC_INPUTS.filter((name) => /_(?:URL|ORIGIN|KEY|ID)$/u.test(name));

function inputsFrom(source) {
  const apiPath = new URL(exampleEnv.EXPO_PUBLIC_API_URL).pathname.replace(/^\/$/u, '');
  return {
    EXPO_PUBLIC_API_URL: `https://${source}-api.example.test${apiPath}`,
    ...Object.fromEntries(
      textInputs.map((name, index) => [name, `https://${source}-${index}.example.test`]),
    ),
  };
}

const fileInputs = inputsFrom('env-file');
const shellInputs = inputsFrom('shell');
const envFile = Object.entries({ ...exampleEnv, ...fileInputs })
  .map(([name, value]) => `${name}="${value}"\n`)
  .join('');

/** The shell of a lab build that sets the API URL and one more input, so `.env` still has others. */
function variantShell(input) {
  return {
    APP_VARIANT: 'lab',
    BAUKIT_LAB_DOMAIN: 'lab.example.com',
    EXPO_PUBLIC_API_URL: shellInputs.EXPO_PUBLIC_API_URL,
    ...(input === undefined ? {} : { [input]: shellInputs[input] }),
  };
}

const cleanShell = Object.fromEntries(
  Object.entries(process.env).filter(
    ([name]) => !/^(?:EXPO_|__EXPO_|APP_VARIANT$|BAUKIT_|NODE_ENV$|NODE_TEST_CONTEXT$)/u.test(name),
  ),
);

async function linkEntries(source, target, skipped, copied = () => false) {
  for (const entry of await readdir(source, { withFileTypes: true })) {
    if (skipped(entry.name)) continue;
    const add = copied(entry) ? copyFile : symlink;
    await add(join(source, entry.name), join(target, entry.name));
  }
}

/** Runs `check` in a copy of the app beside the folders that its config may read. */
async function withProject(check) {
  const root = await mkdtemp(join(tmpdir(), 'variant-environment-'));
  const mobile = basename(mobileRoot);
  const project = join(root, mobile);
  try {
    await mkdir(project);
    await linkEntries(dirname(mobileRoot), root, (name) => name === mobile || name.startsWith('.'));
    await linkEntries(
      mobileRoot,
      project,
      (name) => name.startsWith('.env'),
      (entry) => entry.isFile(),
    );
    await writeFile(join(project, '.env'), envFile);
    await check(project);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}

async function expoConfig(project, shell) {
  const { stdout } = await run(process.execPath, [expoCli, 'config', '--json'], {
    cwd: project,
    env: { ...cleanShell, ...shell },
  });
  return stdout;
}

async function nativeConfig(project, shell) {
  const assets = await mkdtemp(join(dirname(project), 'assets-'));
  await run(process.execPath, [nativeConfigScript, project, assets], {
    cwd: project,
    env: { ...cleanShell, NODE_ENV: 'production', ...shell },
  });
  return readFile(join(assets, 'app.config'), 'utf8');
}

for (const [name, load] of [
  ['the Expo CLI', expoConfig],
  ['the Gradle and Xcode config script', nativeConfig],
]) {
  test(`${name} reads .env in a plain build only`, () =>
    withProject(async (project) => {
      const plain = await load(project, { NODE_ENV: 'development' });
      assert.ok(plain.includes(fileInputs.EXPO_PUBLIC_API_URL), plain);

      const shown = textInputs.find((name) => plain.includes(fileInputs[name]));
      const shell = variantShell(shown);
      const variant = await load(project, shell);
      assert.ok(variant.includes(shellInputs.EXPO_PUBLIC_API_URL), variant);
      if (shown !== undefined) assert.ok(variant.includes(shellInputs[shown]), variant);
      assert.ok(!variant.includes('env-file'), variant);

      const withoutApiUrl = { ...shell, EXPO_PUBLIC_API_URL: undefined };
      await assert.rejects(load(project, withoutApiUrl), /needs EXPO_PUBLIC_API_URL/u);
    }));
}

const readMetroConfig = `
const { default: config } = await import('./metro.config.js');
const names = Object.keys(process.env).filter((name) => name.startsWith('EXPO_PUBLIC_')).sort();
console.log(JSON.stringify({ cacheVersion: config.cacheVersion, names }));
`;

async function metroConfig(project, shell) {
  const { stdout } = await run(
    process.execPath,
    ['--input-type=module', '--eval', readMetroConfig],
    { cwd: project, env: { ...cleanShell, NODE_ENV: 'development', ...shell } },
  );
  return JSON.parse(stdout);
}

test('Metro bundles a variant with its own inputs and its own cache', () =>
  withProject(async (project) => {
    const inherited = { EXPO_PUBLIC_DEBUG_SWITCH: '1' };
    const plain = await metroConfig(project, inherited);
    assert.deepEqual(plain.names, ['EXPO_PUBLIC_DEBUG_SWITCH']);

    const shell = variantShell(textInputs[0]);
    const lab = await metroConfig(project, { ...shell, ...inherited });
    assert.deepEqual(
      lab.names,
      Object.keys(shell)
        .filter((name) => name.startsWith('EXPO_PUBLIC_'))
        .sort(),
    );

    const other = await metroConfig(project, {
      ...shell,
      EXPO_PUBLIC_API_URL: fileInputs.EXPO_PUBLIC_API_URL,
    });
    assert.equal(new Set([plain, lab, other].map((config) => config.cacheVersion)).size, 3);
  }));

test('Metro takes another cache after a change of a public value or the app version', () =>
  withProject(async (project) => {
    const cacheVersion = async (apiUrl) =>
      (await metroConfig(project, { EXPO_PUBLIC_API_URL: apiUrl })).cacheVersion;
    const first = await cacheVersion(fileInputs.EXPO_PUBLIC_API_URL);
    assert.equal(await cacheVersion(fileInputs.EXPO_PUBLIC_API_URL), first);
    assert.notEqual(await cacheVersion(shellInputs.EXPO_PUBLIC_API_URL), first);

    const packageJson = join(project, 'package.json');
    const content = JSON.parse(await readFile(packageJson, 'utf8'));
    await writeFile(packageJson, JSON.stringify({ ...content, version: '999.0.0' }));
    assert.notEqual(await cacheVersion(fileInputs.EXPO_PUBLIC_API_URL), first);
  }));
