import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { parseEnv } from 'node:util';

const mobileRoot = join(import.meta.dirname, '..');
const localAdapter = join(mobileRoot, 'src', 'sign-in', 'local.ts');
const productionAdapter = join(mobileRoot, 'src', 'sign-in', 'production.ts');
const labAdapter = join(mobileRoot, 'src', 'sign-in', 'lab.ts');
const clientHook = join(mobileRoot, 'src', 'sign-in', 'client-hook.ts');
const qaBootstrapHook = join(mobileRoot, 'src', 'sign-in', 'qa-bootstrap.ts');
const placeholder = 'https://example.test';

function buildInput(example) {
  if (example === '') return placeholder;
  return /^https?:/u.test(example) ? new URL(new URL(example).pathname, placeholder).href : example;
}

/** A value for every input in `.env.example`, because an app may refuse a build without one. */
const buildInputs = Object.fromEntries(
  Object.entries(parseEnv(readFileSync(join(mobileRoot, '.env.example'), 'utf8'))).map(
    ([name, example]) => [name, buildInput(example)],
  ),
);
const shell = Object.fromEntries(
  Object.entries(process.env).filter(
    ([name]) => !/^(?:EXPO_|__EXPO_|APP_VARIANT$|BAUKIT_|NODE_ENV$|NODE_TEST_CONTEXT$)/u.test(name),
  ),
);

const printResolved = `
const { default: config } = await import('./metro.config.js');
const files = ${JSON.stringify({
  './sign-in/local': localAdapter,
  './sign-in/client-hook': clientHook,
})};
const resolveRequest = (_context, name) => ({ type: 'sourceFile', filePath: files[name] ?? name });
const resolved = [...Object.keys(files), 'expo-router'].map((name) =>
  config.resolver.resolveRequest({ resolveRequest }, name, 'ios'),
);
console.log(JSON.stringify(resolved));
`;

/** Loads the Metro config in a process of its own, because Node keeps a loaded app config. */
function loadMetroConfig(environment) {
  return spawnSync(process.execPath, ['--input-type=module', '--eval', printResolved], {
    cwd: mobileRoot,
    encoding: 'utf8',
    env: { ...shell, ...buildInputs, BAUKIT_LAB_DOMAIN: 'lab.example.com', ...environment },
  });
}

const cases = [
  ['development', { NODE_ENV: 'development' }, localAdapter, clientHook],
  [
    'development QA',
    { NODE_ENV: 'development', BAUKIT_QA_BUILD: '1' },
    localAdapter,
    qaBootstrapHook,
  ],
  ['production', { NODE_ENV: 'production' }, productionAdapter, clientHook],
  [
    'production QA',
    { NODE_ENV: 'production', BAUKIT_QA_BUILD: '1' },
    localAdapter,
    qaBootstrapHook,
  ],
  [
    'production with a QA flag other than 1',
    { NODE_ENV: 'production', BAUKIT_QA_BUILD: 'true' },
    productionAdapter,
    clientHook,
  ],
  [
    'production with an empty APP_VARIANT',
    { NODE_ENV: 'production', APP_VARIANT: '' },
    productionAdapter,
    clientHook,
  ],
  [
    'production dev variant',
    { NODE_ENV: 'production', APP_VARIANT: 'dev' },
    labAdapter,
    clientHook,
  ],
  [
    'production lab variant',
    { NODE_ENV: 'production', APP_VARIANT: 'lab' },
    labAdapter,
    clientHook,
  ],
  [
    'development dev variant',
    { NODE_ENV: 'development', APP_VARIANT: 'dev' },
    labAdapter,
    clientHook,
  ],
];

for (const [name, environment, adapter, hook] of cases) {
  test(`a ${name} build resolves ${adapter.split('/').at(-1)} and ${hook.split('/').at(-1)}`, () => {
    const { status, stdout, stderr } = loadMetroConfig(environment);
    assert.equal(status, 0, stderr);
    assert.deepEqual(JSON.parse(stdout.trim().split('\n').at(-1)), [
      { type: 'sourceFile', filePath: adapter },
      { type: 'sourceFile', filePath: hook },
      { type: 'sourceFile', filePath: 'expo-router' },
    ]);
  });
}

test('a variant build with the QA flag does not start', () => {
  const { status, stderr } = loadMetroConfig({
    NODE_ENV: 'production',
    APP_VARIANT: 'lab',
    BAUKIT_QA_BUILD: '1',
  });
  assert.notEqual(status, 0);
  assert.match(stderr, /APP_VARIANT and BAUKIT_QA_BUILD=1 cannot be combined/u);
});
