import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { cp, mkdir, mkdtemp, readFile, rm, symlink, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { promisify } from 'node:util';

const run = promisify(execFile);
const mobileRoot = join(import.meta.dirname, '..');
const require = createRequire(import.meta.url);
const packageFile = (name, ...path) =>
  join(dirname(require.resolve(`${name}/package.json`)), ...path);
const expoCli = packageFile('expo', 'bin', 'cli');
const nativeConfigScript = packageFile('expo-constants', 'scripts', 'getAppConfig.js');
const projectFiles = [
  'package.json',
  'app.config.ts',
  'metro.config.js',
  'privacy-manifest.json',
  'plugins',
  'scripts/qa-build-flag.mjs',
  'src/product.ts',
];
const envFile = [
  'EXPO_PUBLIC_API_URL=http://localhost:1234',
  'EXPO_PUBLIC_IMPRINT_URL=http://localhost/imprint',
  'EXPO_PUBLIC_TERMS_URL=http://localhost/terms',
  '',
].join('\n');
const variantShell = {
  APP_VARIANT: 'lab',
  BAUKIT_LAB_DOMAIN: 'lab.example.com',
  EXPO_PUBLIC_API_URL: 'https://api.example.test',
  EXPO_PUBLIC_TERMS_URL: 'https://example.test/terms',
};
const cleanShell = Object.fromEntries(
  Object.entries(process.env).filter(
    ([name]) => !/^(?:EXPO_|__EXPO_|APP_VARIANT$|BAUKIT_|NODE_ENV$|NODE_TEST_CONTEXT$)/u.test(name),
  ),
);

async function withProject(check) {
  const root = await mkdtemp(join(tmpdir(), 'variant-environment-'));
  const project = join(root, 'mobile');
  try {
    await mkdir(project);
    for (const file of projectFiles)
      await cp(join(mobileRoot, file), join(project, file), { recursive: true });
    await symlink(join(mobileRoot, 'node_modules'), join(project, 'node_modules'));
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
  return JSON.parse(stdout);
}

async function nativeConfig(project, shell) {
  const assets = await mkdtemp(join(dirname(project), 'assets-'));
  await run(process.execPath, [nativeConfigScript, project, assets], {
    cwd: project,
    env: { ...cleanShell, NODE_ENV: 'production', ...shell },
  });
  return JSON.parse(await readFile(join(assets, 'app.config'), 'utf8'));
}

for (const [name, load] of [
  ['the Expo CLI', expoConfig],
  ['the Gradle and Xcode config script', nativeConfig],
]) {
  test(`${name} reads .env in a plain build only`, () =>
    withProject(async (project) => {
      const plain = await load(project, {});
      assert.equal(plain.extra.apiBaseUrl, 'http://localhost:1234');
      assert.equal(plain.extra.legal.terms, 'http://localhost/terms');

      const variant = await load(project, variantShell);
      assert.equal(variant.extra.apiBaseUrl, 'https://api.example.test');
      assert.equal(variant.extra.legal.terms, 'https://example.test/terms');
      assert.equal(variant.extra.legal.imprint, '');

      const withoutApiUrl = { ...variantShell, EXPO_PUBLIC_API_URL: undefined };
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
    { cwd: project, env: { ...cleanShell, NODE_ENV: 'production', ...shell } },
  );
  return JSON.parse(stdout);
}

test('Metro bundles a variant with its own inputs and its own cache', () =>
  withProject(async (project) => {
    const inherited = { EXPO_PUBLIC_DEBUG_SWITCH: '1' };
    const plain = await metroConfig(project, inherited);
    assert.deepEqual(plain.names, ['EXPO_PUBLIC_DEBUG_SWITCH']);

    const lab = await metroConfig(project, { ...variantShell, ...inherited });
    assert.deepEqual(lab.names, ['EXPO_PUBLIC_API_URL', 'EXPO_PUBLIC_TERMS_URL']);

    const other = await metroConfig(project, {
      ...variantShell,
      EXPO_PUBLIC_TERMS_URL: 'https://example.test/other',
    });
    assert.equal(new Set([plain, lab, other].map((config) => config.cacheVersion)).size, 3);
  }));
