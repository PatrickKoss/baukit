import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { after, before, describe, it } from 'node:test';
import { ESLint } from 'eslint';
import { library, mobileApp, webApp } from './index.js';

const here = import.meta.dirname;
const RESTRICTED = ['no-restricted-imports', 'no-restricted-globals'];

const bannedImports = [
  "import { useState } from 'react';",
  "import { jsx } from 'react/jsx-runtime';",
  "import { createRoot } from 'react-dom/client';",
  "import { View } from 'react-native';",
  "import AsyncStorage from '@react-native-async-storage/async-storage';",
  "import { useQuery } from '@tanstack/react-query';",
  "import Constants from 'expo-constants';",
  "import { router } from 'expo-router/build/imperative-api';",
  "import { registerRootComponent } from 'expo';",
  "import { requireNativeModule } from '@expo/vector-icons';",
  "import Dexie from 'dexie';",
  "import { DexieRecordStore } from '@baukit/data-contracts-dexie';",
  "import { createApiClient } from '@baukit/api-runtime';",
  "import axios from 'axios';",
  "import ky from 'ky';",
  "import createClient from 'openapi-fetch';",
  "import type { ReactNode } from 'react';",
  "import { type ReactNode } from 'react';",
];

const bannedGlobals = [
  "export const load = () => fetch('/api');",
  'export const width = () => window.innerWidth;',
  "export const node = () => document.getElementById('root');",
  "export const read = () => localStorage.getItem('key');",
];

let root;
const linters = {};

before(() => {
  root = realpathSync(mkdtempSync(join(tmpdir(), 'domain-rules-')));
  writeFileSync(
    join(root, 'tsconfig.json'),
    JSON.stringify({
      extends: join(here, 'tsconfig/strict.json'),
      compilerOptions: { noEmit: true, jsx: 'react-jsx' },
      include: ['src', 'packages'],
    }),
  );
  for (const [name, factory] of Object.entries({ webApp, mobileApp })) {
    linters[name] = new ESLint({
      cwd: root,
      overrideConfigFile: true,
      overrideConfig: factory({ root }),
    });
  }
});

after(() => rmSync(root, { recursive: true }));

async function restrictedRules(kind, file, code) {
  const path = join(root, file);
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, `${code}\n`);
  const [result] = await linters[kind].lintFiles([path]);
  rmSync(path);
  return result.messages
    .map(({ ruleId }) => ruleId)
    .filter((ruleId) => RESTRICTED.includes(ruleId) || ruleId === null);
}

for (const kind of ['webApp', 'mobileApp']) {
  describe(`${kind} domain layer`, () => {
    for (const code of bannedImports) {
      it(`rejects \`${code}\` in src/domain and a domain package`, async () => {
        const full = `${code}\nexport type Marker = 1;`;
        assert.deepEqual(await restrictedRules(kind, 'src/domain/rule.ts', full), [
          'no-restricted-imports',
        ]);
        assert.deepEqual(await restrictedRules(kind, 'packages/domain/src/rule.ts', full), [
          'no-restricted-imports',
        ]);
      });

      it(`accepts \`${code}\` outside the domain`, async () => {
        const full = `${code}\nexport type Marker = 1;`;
        assert.deepEqual(await restrictedRules(kind, 'src/screen.ts', full), []);
      });
    }

    for (const code of bannedGlobals) {
      it(`rejects \`${code}\` in src/domain and accepts it outside`, async () => {
        assert.deepEqual(await restrictedRules(kind, 'src/domain/rule.ts', code), [
          'no-restricted-globals',
        ]);
        assert.deepEqual(await restrictedRules(kind, 'src/screen.ts', code), []);
      });
    }

    it('accepts pure imports and local bindings named like browser globals', async () => {
      const code = [
        "import { isRecord } from '@baukit/type-guards';",
        "import { parseLimitsPolicy } from '@baukit/data-contracts/limits';",
        "import { reactions } from './reactions';",
        'export const span = (window: readonly number[]): number => window.length;',
        'export const guard = isRecord;',
        'export const parse = parseLimitsPolicy;',
        'export const all = reactions;',
      ].join('\n');
      assert.deepEqual(await restrictedRules(kind, 'src/domain/rule.ts', code), []);
    });
  });
}

describe('severity in the app presets', () => {
  const severity = async (kind, rule, file) => {
    const config = await linters[kind].calculateConfigForFile(join(root, file));
    return config.rules[`baukit/${rule}`]?.[0];
  };

  it('reports a reloading link in the source of a web app', async () => {
    assert.equal(await severity('webApp', 'no-reloading-link', 'src/App.tsx'), 2);
  });

  it('keeps no-reloading-link off in web tests and in mobile apps', async () => {
    assert.equal(await severity('webApp', 'no-reloading-link', 'src/App.test.tsx'), undefined);
    assert.equal(await severity('mobileApp', 'no-reloading-link', 'src/App.tsx'), undefined);
  });

  for (const rule of ['no-missing-device-crypto', 'no-missing-hermes-api', 'secure-store-key']) {
    it(`reports ${rule} in code that runs on a device only`, async () => {
      assert.equal(await severity('mobileApp', rule, 'src/App.tsx'), 2);
      assert.equal(await severity('mobileApp', rule, 'src/storage.ts'), 2);
      assert.equal(await severity('mobileApp', rule, 'src/storage.web.ts'), undefined);
      assert.equal(await severity('webApp', rule, 'src/storage.ts'), undefined);
    });
  }

  it('reports device rules in the packages that a library names as device code', async () => {
    const linter = new ESLint({
      cwd: root,
      overrideConfigFile: true,
      overrideConfig: library({ root, deviceFiles: ['packages/sync/src/**/*.ts'] }),
    });
    const rulesOf = async (file) => {
      const { rules } = await linter.calculateConfigForFile(join(root, file));
      return rules['baukit/no-missing-hermes-api']?.[0];
    };
    assert.equal(await rulesOf('packages/sync/src/client.ts'), 2);
    assert.equal(await rulesOf('packages/sync/src/client.web.ts'), undefined);
    assert.equal(await rulesOf('packages/sync/src/client.test.ts'), undefined);
    assert.equal(await rulesOf('packages/server/src/client.ts'), undefined);
  });

  it('reports a SecureStore write without keychainAccessible in a mobile app', async () => {
    assert.equal(await severity('mobileApp', 'secure-store-accessible', 'src/storage.ts'), 2);
  });

  it('reports timestamps ordered as text in both apps', async () => {
    for (const kind of ['webApp', 'mobileApp']) {
      assert.equal(await severity(kind, 'no-text-instant-order', 'src/entries.ts'), 2, kind);
    }
  });
});
