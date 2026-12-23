import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { after, describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';
import { audit } from './audit.js';
import { boxShadowRules, reactAppRules, reactNativeRules } from './react-rules.js';
import { testRules } from './rules-for-tests.js';

const here = import.meta.dirname;
const roots = [];
const LINT = 'eslint . --max-warnings=0';

function config(kind, extra = '') {
  return `import { ${kind} } from ${JSON.stringify(join(here, 'index.js'))};
export default [...${kind}({ root: import.meta.dirname }), ${extra}];
`;
}

function tsconfig(compilerOptions = {}) {
  return JSON.stringify({
    extends: join(here, 'tsconfig/strict.json'),
    compilerOptions: { noEmit: true, ...compilerOptions },
    include: ['src'],
  });
}

const cleanPackage = {
  'package.json': JSON.stringify({ type: 'module', scripts: { lint: LINT } }),
  'eslint.config.js': config('library'),
  'tsconfig.json': tsconfig(),
  'src/a.ts': 'export const a = 1;\n',
};

function repository(changes) {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'lint-audit-')));
  roots.push(root);
  for (const [file, content] of Object.entries({ ...cleanPackage, ...changes })) {
    if (content === undefined) continue;
    mkdirSync(dirname(join(root, file)), { recursive: true });
    writeFileSync(join(root, file), content);
  }
  execFileSync('git', ['init', '-q'], { cwd: root });
  execFileSync('git', ['add', '-A'], { cwd: root });
  return root;
}

async function problemsOf(changes) {
  const findings = await audit(repository(changes), ['.']);
  return findings.map(({ file, problem }) => `${file}: ${problem}`);
}

const uncovered = 'no lint config covers the file, or it is ignored';

after(() => {
  for (const root of roots) rmSync(root, { recursive: true });
});

describe('new files', () => {
  it('reports a file before git add', async () => {
    const root = repository({});
    mkdirSync(join(root, 'tools'));
    writeFileSync(join(root, 'tools/new.ts'), 'export const a = 1;\n');
    assert.ok(
      (await audit(root, ['.'])).some(
        ({ file, problem }) => file === 'tools/new.ts' && problem.startsWith('no tsconfig'),
      ),
    );
  });
});

describe('packages that are not installed', () => {
  it('reports a package whose ESLint config cannot load instead of stopping', async () => {
    const found = await problemsOf({
      'eslint.config.js': "import config from 'not-installed-config';\nexport default config;\n",
    });
    assert.ok(
      found.some((line) =>
        line.startsWith('src/a.ts: cannot load its ESLint config, install its package first'),
      ),
      found.join('\n'),
    );
  });
});

describe('rules for tests and apps', () => {
  it('reports every React rule that an app turns off', async () => {
    const names = [reactAppRules, reactNativeRules, boxShadowRules].flatMap(({ rules }) =>
      Object.keys(rules),
    );
    const rules = Object.fromEntries(names.map((name) => [name, 'off']));
    const found = await problemsOf({
      'eslint.config.js': config('mobileApp', `{ rules: ${JSON.stringify(rules)} }`),
      'package.json': JSON.stringify({
        type: 'module',
        scripts: { lint: LINT },
        dependencies: { 'react-native': '0.86.0' },
      }),
    });
    for (const name of names) {
      assert.ok(
        found.includes(`src/a.ts: lint rule ${name} is off or weaker than the shared config`),
        name,
      );
    }
  });

  it('reports an app that turns the domain layer rules off or narrows them', async () => {
    const app = JSON.stringify({
      type: 'module',
      scripts: { lint: LINT },
      dependencies: { 'react-dom': '19.2.0' },
    });
    const domain = {
      'package.json': app,
      'src/domain/a.ts': 'export const a = 1;\n',
      'src/domain/legacy/b.ts': 'export const b = 1;\n',
    };
    const domainProblems = async (extra) =>
      (await problemsOf({ ...domain, 'eslint.config.js': config('webApp', extra) }))
        .filter((line) => line.includes('no-restricted-'))
        .sort();
    assert.deepEqual(await domainProblems(), []);
    const off = "{ files: ['src/domain/legacy/**'], rules: { 'no-restricted-imports': 'off' } }";
    assert.deepEqual(await domainProblems(off), [
      'src/domain/legacy/b.ts: lint rule no-restricted-imports is off or weaker than the shared config',
    ]);
    const narrowed = `{ files: ['**/src/domain/**'], rules: {
      'no-restricted-imports': ['error', { patterns: [{ group: ['react'] }] }],
      'no-restricted-globals': ['error', 'fetch'],
    } }`;
    assert.deepEqual(await domainProblems(narrowed), [
      'src/domain/a.ts: lint rule no-restricted-globals has weaker options than the shared config',
      'src/domain/a.ts: lint rule no-restricted-imports has weaker options than the shared config',
      'src/domain/legacy/b.ts: lint rule no-restricted-globals has weaker options than the shared config',
      'src/domain/legacy/b.ts: lint rule no-restricted-imports has weaker options than the shared config',
    ]);
  });

  it('reports every test rule that a package turns off', async () => {
    const names = testRules.flatMap(({ rules }) => Object.keys(rules));
    const rules = Object.fromEntries(names.map((name) => [name, 'off']));
    const found = await problemsOf({
      'eslint.config.js': config('library', `{ rules: ${JSON.stringify(rules)} }`),
      'src/a.spec.ts': 'export const spec = 1;\n',
    });
    assert.deepEqual(
      found.sort(),
      names
        .map((name) => `src/a.spec.ts: lint rule ${name} is off or weaker than the shared config`)
        .sort(),
    );
  });
});

describe('lint config', () => {
  it('accepts a package on a factory', async () => {
    assert.deepEqual(await problemsOf({}), []);
  });

  it('reports files without a lint config', async () => {
    const found = await problemsOf({ 'eslint.config.js': undefined });
    assert.deepEqual(found, [`src/a.ts: ${uncovered}`]);
  });

  it('reports an ignored file unless it is marked as generated', async () => {
    const ignore = { 'eslint.config.js': config('library', "{ ignores: ['src/api.ts'] }") };
    const source = 'export const api = 1;\n';
    assert.deepEqual(await problemsOf({ ...ignore, 'src/api.ts': source }), [
      `src/api.ts: ${uncovered}`,
    ]);
    const generated = `/** @generated */\n${source}`;
    assert.deepEqual(await problemsOf({ ...ignore, 'src/api.ts': generated }), []);
  });

  it('reports a rule that is off, weaker, or has weaker options', async () => {
    const rules = {
      '@typescript-eslint/no-explicit-any': 'off',
      '@typescript-eslint/no-floating-promises': 'warn',
      'max-params': ['error', 9],
      'no-console': ['error', { allow: ['log'] }],
    };
    const weaker = `{ files: ['src/**'], rules: ${JSON.stringify(rules)} }`;
    assert.deepEqual((await problemsOf({ 'eslint.config.js': config('library', weaker) })).sort(), [
      'src/a.ts: lint rule @typescript-eslint/no-explicit-any is off or weaker than the shared config',
      'src/a.ts: lint rule @typescript-eslint/no-floating-promises is off or weaker than the shared config',
      'src/a.ts: lint rule max-params has weaker options than the shared config',
      'src/a.ts: lint rule no-console has weaker options than the shared config',
    ]);
  });

  it('accepts a stricter limit', async () => {
    const stricter = "{ files: ['src/**'], rules: { 'max-params': ['error', 2] } }";
    assert.deepEqual(await problemsOf({ 'eslint.config.js': config('library', stricter) }), []);
  });

  it('reports a web app and an extension without jsx-a11y', async () => {
    const manifest = { type: 'module', scripts: { lint: LINT } };
    const web = JSON.stringify({ ...manifest, dependencies: { 'react-dom': '19.0.0' } });
    const component = { 'src/a.ts': undefined, 'src/A.tsx': 'export const a = 1;\n' };
    const [webProblem] = await problemsOf({ ...component, 'package.json': web });
    assert.match(webProblem, /rules are missing: .*jsx-a11y\/alt-text/);
    const [extensionProblem] = await problemsOf({
      ...component,
      'manifest.json': '{"manifest_version":3}',
    });
    assert.match(extensionProblem, /rules are missing: .*jsx-a11y\/alt-text/);
  });

  it('reports a mobile app without react-native-a11y and no-raw-color', async () => {
    const [problem] = await problemsOf({
      'package.json': JSON.stringify({
        type: 'module',
        scripts: { lint: LINT },
        dependencies: { expo: '57.0.0' },
      }),
      'src/a.ts': undefined,
      'src/A.tsx': 'export const a = 1;\n',
    });
    assert.match(problem, /react-native-a11y\/.*@baukit\/ui-tokens\/no-raw-color/);
  });

  it('lets an app name its token files but not a glob of them', async () => {
    const web = {
      'package.json': JSON.stringify({
        type: 'module',
        scripts: { lint: LINT },
        dependencies: { 'react-dom': '19.0.0' },
      }),
    };
    const withTokens = (file) =>
      config('webApp').replace('root:', `tokenFiles: ['${file}'], root:`);
    const named = { ...web, 'eslint.config.js': withTokens('src/theme/tokens.css') };
    assert.deepEqual(await problemsOf(named), []);
    const [problem] = await problemsOf({ ...web, 'eslint.config.js': withTokens('src/**') });
    assert.match(problem, /no-raw-color has weaker options/);
  });
});

describe('factory options', () => {
  it('accepts the rules a mobile app drops for the token files it names', async () => {
    const found = await problemsOf({
      'package.json': JSON.stringify({
        type: 'module',
        scripts: { lint: LINT },
        dependencies: { expo: '57.0.0' },
      }),
      'eslint.config.js': config('mobileApp').replace(
        'root:',
        "tokenFiles: ['src/tokens.ts', 'src/palette.ts'], root:",
      ),
      'src/palette.ts': 'export const palette = 1;\n',
    });
    assert.deepEqual(found, []);
  });

  it('accepts stable query deps passed to the factory and nothing looser', async () => {
    const web = {
      'package.json': JSON.stringify({
        type: 'module',
        scripts: { lint: LINT },
        dependencies: { 'react-dom': '19.0.0', '@tanstack/react-query': '5.0.0' },
      }),
    };
    const withDeps = config('webApp').replace(
      'root:',
      "stableQueryDeps: { types: ['ApiClient'] }, root:",
    );
    assert.deepEqual(await problemsOf({ ...web, 'eslint.config.js': withDeps }), []);
    const loose = "{ rules: { '@tanstack/query/exhaustive-deps': 'off' } }";
    const [problem] = await problemsOf({ ...web, 'eslint.config.js': config('webApp', loose) });
    assert.match(problem, /exhaustive-deps is off or weaker/);
  });
});

describe('TanStack Router file routes', () => {
  const web = {
    'package.json': JSON.stringify({
      type: 'module',
      scripts: { lint: LINT },
      dependencies: { 'react-dom': '19.0.0' },
    }),
    'src/routes/index.tsx': 'export const a = 1;\n',
  };
  const routes = "tanstackRouteFiles: ['src/routes/**/*.tsx'], root:";

  it('accepts the route rules the factory sets', async () => {
    const withRoutes = config('webApp').replace('root:', routes);
    assert.deepEqual(await problemsOf({ ...web, 'eslint.config.js': withRoutes }), []);
  });

  it('reports a route block that allows more than the factory', async () => {
    const looser = `{ files: ['src/routes/**'], rules: {
      'react-refresh/only-export-components': ['error', { allowExportNames: ['Route', 'loader'] }],
      '@typescript-eslint/only-throw-error': ['error', { allow: [{ from: 'lib', name: 'Error' }] }],
    } }`;
    const found = await problemsOf({
      ...web,
      'eslint.config.js': config('webApp', looser).replace('root:', routes),
    });
    assert.deepEqual(found.sort(), [
      'src/routes/index.tsx: lint rule @typescript-eslint/only-throw-error has weaker options than the shared config',
      'src/routes/index.tsx: lint rule react-refresh/only-export-components has weaker options than the shared config',
    ]);
  });
});

describe('rules from ESLint and its plugins', () => {
  it('reports an adopted rule that is off', async () => {
    const weaker = "{ files: ['src/**'], rules: { 'no-nested-ternary': 'off', eqeqeq: 'off' } }";
    assert.deepEqual((await problemsOf({ 'eslint.config.js': config('library', weaker) })).sort(), [
      'src/a.ts: lint rule eqeqeq is off or weaker than the shared config',
      'src/a.ts: lint rule no-nested-ternary is off or weaker than the shared config',
    ]);
  });

  it('requires the React Query rules only in an app that uses React Query', async () => {
    const webOnLibraryConfig = async (dependencies) => {
      const manifest = { type: 'module', scripts: { lint: LINT }, dependencies };
      const found = await problemsOf({ 'package.json': JSON.stringify(manifest) });
      return found.join('\n');
    };
    const reactDom = { 'react-dom': '19.0.0' };
    const withQuery = { ...reactDom, '@tanstack/react-query': '5.0.0' };
    assert.match(
      await webOnLibraryConfig(withQuery),
      /missing: .*@tanstack\/query\/exhaustive-deps/,
    );
    const withoutQuery = await webOnLibraryConfig(reactDom);
    assert.match(withoutQuery, /missing: .*no-unsafe-type-assertion/);
    assert.doesNotMatch(withoutQuery, /@tanstack/);
  });
});

describe('exceptions to the shared config', () => {
  it('reports unused disable directives that are not errors', async () => {
    const lenient = "{ linterOptions: { reportUnusedDisableDirectives: 'off' } }";
    const found = await problemsOf({ 'eslint.config.js': config('library', lenient) });
    assert.ok(found.includes('src/a.ts: unused eslint-disable directives are not errors'));
  });
});

describe('packages and compiler flags', () => {
  it('reports missing compiler flags and files no tsconfig includes', async () => {
    const flags = { noUnusedLocals: false, strictNullChecks: false };
    assert.deepEqual(await problemsOf({ 'tsconfig.json': tsconfig(flags) }), [
      'src/a.ts: tsconfig.json does not set noUnusedLocals, strictNullChecks',
    ]);
    assert.deepEqual(await problemsOf({ 'tool.ts': 'export const tool = 1;\n' }), [
      "tool.ts: no tsconfig includes the file; add it to the package tsconfig's `include`, as the templates do with `*.config.ts`",
    ]);
  });

  it('reports a package whose lint script skips files', async () => {
    for (const lint of ['eslint src', "eslint . --ignore-pattern 'src/**' --max-warnings=0"]) {
      const found = await problemsOf({
        'eslint.config.js': undefined,
        'package.json': JSON.stringify({ type: 'module', scripts: { lint } }),
      });
      assert.ok(
        found.includes('src/a.ts: no script in package.json runs `eslint . --max-warnings=0`'),
      );
    }
  });

  it('lints files outside every package', async () => {
    const found = await problemsOf({
      'package.json': undefined,
      'eslint.config.js': undefined,
      'eslint.config.mjs': config('library'),
      'tsconfig.json': undefined,
      'src/a.ts': undefined,
      'scripts/tool.mjs': 'missing();\n',
    });
    assert.deepEqual(found, ["scripts/tool.mjs: line 1: 'missing' is not defined. (no-undef)"]);
  });

  it('exits with 1 on findings and 0 without', () => {
    const command = fileURLToPath(new URL('lint-audit.js', import.meta.url));
    const run = (changes) =>
      spawnSync(process.execPath, [command], { cwd: repository(changes), encoding: 'utf8' });
    assert.equal(run({}).status, 0);
    const failed = run({ 'tsconfig.json': tsconfig({ strict: false }) });
    assert.equal(failed.status, 1);
    assert.match(failed.stderr, /tsconfig\.json does not set strict\n {2}src\/a\.ts/);
  });
});
