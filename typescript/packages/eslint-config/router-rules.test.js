import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { after, describe, it } from 'node:test';
import { ESLint } from 'eslint';
import { webApp } from './factories.js';

const RULES = ['@typescript-eslint/only-throw-error', 'react-refresh/only-export-components'];

const route = `import { notFound, redirect } from '@tanstack/router-core';
import { lookup } from './lookup';
export const Route = {
  beforeLoad: (signedIn: boolean) => {
    if (!signedIn) throw redirect();
    if (!lookup()) throw notFound();
  },
};
export function Page() {
  return null;
}
`;

const files = {
  'package.json': JSON.stringify({ type: 'module', dependencies: { 'react-dom': '19.0.0' } }),
  'tsconfig.json': JSON.stringify({
    extends: join(import.meta.dirname, 'tsconfig/strict.json'),
    compilerOptions: { noEmit: true, jsx: 'react-jsx' },
    include: ['src'],
  }),
  'node_modules/@tanstack/router-core/package.json': JSON.stringify({
    name: '@tanstack/router-core',
    version: '1.0.0',
    types: 'index.d.ts',
  }),
  'node_modules/@tanstack/router-core/index.d.ts': `export type Redirect = Response & { readonly options: object };
export type NotFoundError = { readonly isNotFound: true };
export declare function redirect(): Redirect;
export declare function notFound(): NotFoundError;
`,
  'src/routes/index.tsx': route,
  'src/routes/lookup.ts': 'export const lookup = (): boolean => true;\n',
  'src/page.tsx': route.replace('./lookup', './routes/lookup'),
};

const root = realpathSync(mkdtempSync(join(tmpdir(), 'router-rules-')));
for (const [file, content] of Object.entries(files)) {
  mkdirSync(dirname(join(root, file)), { recursive: true });
  writeFileSync(join(root, file), content);
}
after(() => rmSync(root, { recursive: true }));

async function routeProblems(file) {
  const eslint = new ESLint({
    cwd: root,
    overrideConfigFile: true,
    overrideConfig: webApp({ root, tanstackRouteFiles: ['src/routes/**/*.tsx'] }),
  });
  const [result] = await eslint.lintFiles([file]);
  return result.messages.map(({ ruleId }) => ruleId).filter((rule) => RULES.includes(rule));
}

describe('tanstackRouteFiles', () => {
  it('lets a route file export Route and throw redirect() or notFound()', async () => {
    assert.deepEqual(await routeProblems('src/routes/index.tsx'), []);
  });

  it('keeps both rules on files outside the route globs', async () => {
    assert.deepEqual((await routeProblems('src/page.tsx')).sort(), [
      '@typescript-eslint/only-throw-error',
      '@typescript-eslint/only-throw-error',
      'react-refresh/only-export-components',
    ]);
  });
});
