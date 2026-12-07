import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { ESLint } from 'eslint';
import { library, mobileApp, webApp } from './index.js';

async function undefinedNames(factory, filePath, code) {
  const eslint = new ESLint({
    cwd: import.meta.dirname,
    overrideConfigFile: true,
    overrideConfig: factory({ root: import.meta.dirname }),
  });
  const [result] = await eslint.lintText(code, { filePath });
  return result.messages
    .filter(({ ruleId }) => ruleId === 'no-undef')
    .map(({ message }) => message);
}

const cases = [
  {
    name: 'a service worker in public/',
    path: 'public/sw.js',
    code: "importScripts('./worker.js');\nself.addEventListener('fetch', () => caches.keys());\n",
  },
  {
    name: 'a service worker outside public/',
    path: 'scripts/inbox-service-worker.js',
    code: "importScripts('./worker.js');\n",
  },
  {
    name: 'a jest setup file',
    path: 'jest.setup.cjs',
    code: "jest.mock('expo-font');\n",
  },
  {
    name: 'a Maestro runScript file',
    path: '.maestro/scripts/session.js',
    code: "const response = http.post('/x', { body: json({}) });\noutput.token = maestro.copiedText + response.body;\n",
  },
  {
    name: 'a Playwright script with page callbacks',
    path: 'scripts/theme.browser.mjs',
    code: 'export const read = () => document.activeElement?.id ?? process.argv[2];\n',
  },
];

describe('runtime globals', () => {
  for (const [kind, factory] of Object.entries({ webApp, mobileApp, library })) {
    for (const { name, path, code } of cases) {
      it(`${kind} knows the globals of ${name}`, async () => {
        assert.deepEqual(await undefinedNames(factory, path, code), []);
      });
    }

    it(`${kind} keeps no-undef for plain Node scripts`, async () => {
      const problems = await undefinedNames(
        factory,
        'scripts/build.mjs',
        'export const x = document;\n',
      );
      assert.deepEqual(problems, ["'document' is not defined."]);
    });
  }
});
