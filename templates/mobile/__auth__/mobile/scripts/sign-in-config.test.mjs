import assert from 'node:assert/strict';
import { join } from 'node:path';
import { test } from 'node:test';

const mobileRoot = join(import.meta.dirname, '..');
const localAdapter = join(mobileRoot, 'src', 'sign-in', 'local.ts');
const productionAdapter = join(mobileRoot, 'src', 'sign-in', 'production.ts');
const labAdapter = join(mobileRoot, 'src', 'sign-in', 'lab.ts');
const clientHook = join(mobileRoot, 'src', 'sign-in', 'client-hook.ts');
const qaBootstrapHook = join(mobileRoot, 'src', 'sign-in', 'qa-bootstrap.ts');
const variables = ['NODE_ENV', 'BAUKIT_QA_BUILD', 'APP_VARIANT'];
let loads = 0;

async function withEnvironment(environment, load) {
  const saved = process.env;
  process.env = {
    ...Object.fromEntries(Object.entries(saved).filter(([name]) => !variables.includes(name))),
    ...environment,
  };
  try {
    loads += 1;
    return await load(loads);
  } finally {
    process.env = saved;
  }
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
    'production lab variant with QA flag',
    { NODE_ENV: 'production', APP_VARIANT: 'lab', BAUKIT_QA_BUILD: '1' },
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
  test(`a ${name} build resolves ${adapter.split('/').at(-1)} and ${hook.split('/').at(-1)}`, async () => {
    const config = await withEnvironment(
      environment,
      async (key) => (await import(`../metro.config.js?case=${key}`)).default,
    );
    const delegate = (_context, moduleName) => ({
      type: 'sourceFile',
      filePath:
        moduleName === './sign-in/local'
          ? localAdapter
          : moduleName === './sign-in/client-hook'
            ? clientHook
            : moduleName,
    });
    const resolveRequest = (moduleName) =>
      config.resolver.resolveRequest({ resolveRequest: delegate }, moduleName, 'ios');
    assert.deepEqual(resolveRequest('./sign-in/local'), {
      type: 'sourceFile',
      filePath: adapter,
    });
    assert.deepEqual(resolveRequest('./sign-in/client-hook'), {
      type: 'sourceFile',
      filePath: hook,
    });
    assert.deepEqual(resolveRequest('expo-router'), {
      type: 'sourceFile',
      filePath: 'expo-router',
    });
  });
}
