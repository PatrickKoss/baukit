import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { ESLint } from 'eslint';
import tseslint from 'typescript-eslint';
import * as entry from './index.js';
import { base, baseRules, consoleSinkFiles, react, scripts, testFiles } from './presets.js';
import { reactWeb } from './react-web.js';

async function lintSource(code, filePath) {
  const eslint = new ESLint({
    overrideConfigFile: true,
    overrideConfig: [...base(), { ...tseslint.configs.disableTypeChecked, files: ['**/*.ts'] }],
  });
  const [result] = await eslint.lintText(code, { filePath });
  return result.messages.map((message) => message.ruleId);
}

async function lintScript(code) {
  const eslint = new ESLint({ overrideConfigFile: true, overrideConfig: scripts() });
  const [result] = await eslint.lintText(code, { filePath: 'tool.mjs' });
  return result.messages.map((message) => message.ruleId);
}

describe('@baukit/eslint-config', () => {
  it('reports functions with more than four parameters in scripts', async () => {
    const rules = await lintScript(
      'export function f(a, b, c, d, e) { return a + b + c + d + e; }\n',
    );
    assert.deepEqual(rules, ['max-params']);
  });

  it('accepts four parameters and Node globals in scripts', async () => {
    const rules = await lintScript(
      'export function f(a, b, c, d) { return process.argv[a + b + c + d]; }\n',
    );
    assert.deepEqual(rules, []);
  });

  it('rejects a disable directive without a reason and a blanket disable', async () => {
    const bare = await lintScript('// eslint-disable-next-line no-undef\nexport const x = y;\n');
    assert.deepEqual(bare, ['@eslint-community/eslint-comments/require-description']);
    const blanket = await lintScript('/* eslint-disable */\nexport const x = 1;\n');
    assert.ok(blanket.includes('@eslint-community/eslint-comments/no-unlimited-disable'));
  });

  it('accepts a disable directive with a reason and reports an unused one', async () => {
    const reasoned = await lintScript(
      '// eslint-disable-next-line no-undef -- y is injected by the host\nexport const x = y;\n',
    );
    assert.deepEqual(reasoned, []);
    const unused = await lintScript(
      '// eslint-disable-next-line no-undef -- stale\nexport const x = 1;\n',
    );
    assert.deepEqual(unused, [null]);
  });

  it('scopes every base block to the requested files and relaxes test size limits', () => {
    const configs = base({ files: ['src/**/*.ts'] });
    const testBlock = configs.at(-2);
    assert.deepEqual(testBlock.files, testFiles);
    assert.equal(testBlock.rules['max-lines-per-function'], 'off');
    assert.deepEqual(configs.at(-1).files, consoleSinkFiles);
    assert.deepEqual(configs.at(-4).rules, baseRules);
    for (const config of configs.slice(0, -2)) assert.deepEqual(config.files, ['src/**/*.ts']);
  });

  it('rejects console calls in app code and tests', async () => {
    const code = "console.log('loaded');\nexport const x = 1;\n";
    assert.deepEqual(await lintSource(code, 'src/app.ts'), ['no-console']);
    assert.deepEqual(await lintSource(code, 'src/app.test.ts'), ['no-console']);
  });

  it('lets the telemetry packages and scripts write to the console', async () => {
    const code = "console.error('export failed');\nexport const x = 1;\n";
    assert.deepEqual(await lintSource(code, 'packages/telemetry-web/src/sink.ts'), []);
    assert.deepEqual(await lintScript(code), []);
  });

  it('adds react hooks to react and jsx-a11y to reactWeb', () => {
    const hooks = react().at(-1);
    assert.equal(hooks.rules['react-hooks/rules-of-hooks'], 'error');
    const a11y = reactWeb({ domFiles: ['src/web.tsx'] }).at(-1);
    assert.deepEqual(a11y.files, ['src/web.tsx']);
    assert.ok(Object.keys(a11y.rules).some((rule) => rule.startsWith('jsx-a11y/')));
  });

  it('exports the factories instead of the base and react presets', () => {
    assert.equal('base' in entry, false);
    assert.equal('react' in entry, false);
    assert.equal(typeof entry.webApp, 'function');
  });
});

describe('localized option', () => {
  it('enables localization rules only when localized is configured', async () => {
    const rulesFor = async (localized) => {
      const eslint = new ESLint({
        cwd: import.meta.dirname,
        overrideConfigFile: true,
        overrideConfig: entry.webApp({ root: import.meta.dirname, localized }),
      });
      const config = await eslint.calculateConfigForFile('src/App.tsx');
      return {
        copy: config.rules['baukit/no-unlocalized-copy'],
        locale: config.rules['baukit/no-implicit-locale-format'],
      };
    };
    assert.deepEqual(await rulesFor(undefined), { copy: undefined, locale: undefined });
    assert.deepEqual(await rulesFor(true), { copy: [2], locale: [2] });
    assert.deepEqual(await rulesFor({ allowedText: ['Redemut'], allowedLocales: ['en-US'] }), {
      copy: [2, { allowedText: ['Redemut'] }],
      locale: [2, { allowedLocales: ['en-US'] }],
    });
  });
});

describe('ignored paths', () => {
  it('ignores the output of test tools at any depth', async () => {
    const eslint = new ESLint({
      cwd: import.meta.dirname,
      overrideConfigFile: true,
      overrideConfig: entry.webApp({ root: import.meta.dirname }),
    });
    for (const directory of ['playwright-report', 'blob-report', 'test-results', '.stryker-tmp']) {
      for (const parent of ['', 'e2e/']) {
        const bundle = `${parent}${directory}/suite/trace/assets/viewer.js`;
        assert.equal(await eslint.isPathIgnored(bundle), true, bundle);
      }
    }
    assert.equal(await eslint.isPathIgnored('e2e/tests/playwright-report.ts'), false);
  });

  it('lets a product ignore a vendored bundle without ignoring service workers', async () => {
    const eslint = new ESLint({
      cwd: import.meta.dirname,
      overrideConfigFile: true,
      overrideConfig: [
        ...entry.webApp({ root: import.meta.dirname }),
        { ignores: ['public/pdfjs/**'] },
      ],
    });
    assert.equal(await eslint.isPathIgnored('public/pdfjs/pdf.worker-1a2b.mjs'), true);
    assert.equal(await eslint.isPathIgnored('public/sw.js'), false);
  });
});

describe('reactWeb', () => {
  it('finds label text three elements deep', async () => {
    const eslint = new ESLint({
      overrideConfigFile: true,
      overrideConfig: [
        ...reactWeb(),
        { ...tseslint.configs.disableTypeChecked, files: ['**/*.tsx'] },
      ],
    });
    const label = (text) => `export const A = () => <label>${text}<input /></label>;\n`;
    const lint = async (code) => {
      const [result] = await eslint.lintText(code, { filePath: 'src/A.tsx' });
      return result.messages
        .map(({ ruleId }) => ruleId)
        .filter((id) => id?.startsWith('jsx-a11y/'));
    };
    assert.deepEqual(await lint(label('<span><strong>Name</strong></span>')), []);
    assert.deepEqual(await lint(label('<span><span><strong>Name</strong></span></span>')), [
      'jsx-a11y/label-has-associated-control',
    ]);
  });

  it('lets a region take tabIndex 0 so the keyboard can scroll it', async () => {
    const eslint = new ESLint({
      overrideConfigFile: true,
      overrideConfig: [
        ...reactWeb(),
        { ...tseslint.configs.disableTypeChecked, files: ['**/*.tsx'] },
      ],
    });
    const lint = async (element) => {
      const [result] = await eslint.lintText(`export const A = () => ${element};\n`, {
        filePath: 'src/A.tsx',
      });
      return result.messages
        .map(({ ruleId }) => ruleId)
        .filter((id) => id === 'jsx-a11y/no-noninteractive-tabindex');
    };
    assert.deepEqual(await lint('<div role="region" aria-label="Board" tabIndex={0} />'), []);
    assert.deepEqual(await lint('<div role="article" tabIndex={0} />'), [
      'jsx-a11y/no-noninteractive-tabindex',
    ]);
    assert.deepEqual(await lint('<section tabIndex={0} />'), [
      'jsx-a11y/no-noninteractive-tabindex',
    ]);
  });
});
