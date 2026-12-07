import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { ESLint } from 'eslint';
import { mobileApp, webApp } from './index.js';

const RULE = '@baukit/ui-tokens/no-raw-color';

async function ruleFor(factory, filePath) {
  const eslint = new ESLint({
    cwd: import.meta.dirname,
    overrideConfigFile: true,
    overrideConfig: factory({ root: import.meta.dirname }),
  });
  const config = await eslint.calculateConfigForFile(filePath);
  return config.rules[RULE];
}

describe('no-raw-color scope', () => {
  for (const [name, factory] of Object.entries({ webApp, mobileApp })) {
    it(`${name} checks app code`, async () => {
      assert.ok(await ruleFor(factory, 'src/card.tsx'));
    });

    it(`${name} leaves color values in tests alone`, async () => {
      assert.equal(await ruleFor(factory, 'src/theme/tokens.test.ts'), undefined);
      assert.equal(await ruleFor(factory, 'src/__tests__/settings.ts'), undefined);
      assert.equal(await ruleFor(factory, 'src/theme.spec.tsx'), undefined);
    });
  }
});

describe('mobileApp token files', () => {
  it('allows raw colors in src/theme/tokens.ts', async () => {
    const [, { allowedFiles }] = await ruleFor(mobileApp, 'src/theme/tokens.ts');
    assert.ok(allowedFiles.includes('src/theme/tokens.ts'));
  });
});
