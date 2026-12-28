import assert from 'node:assert/strict';
import { mkdtempSync, {% if context.auth_enabled %}readFileSync, {% endif %}rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { describe, it, test } from 'node:test';

import { {% if context.auth_enabled %}ESLint, Linter, {% endif %}RuleTester } from 'eslint';

import sensitiveData, { personalFields, readPersonalFields } from './eslint-sensitive-data.mjs';

RuleTester.describe = describe;
RuleTester.it = it;
RuleTester.itOnly = it.only;

const tester = new RuleTester({ languageOptions: { ecmaVersion: 'latest', sourceType: 'module' } });
const personal = [{ personalFields: ['owner_id', 'email', 'name'] }];
const IMPORT = "import Storage from '@react-native-async-storage/async-storage';";

tester.run('no-sensitive-log', sensitiveData.rules['no-sensitive-log'], {
  valid: [
    { code: "console.warn('token refresh failed', status);", options: personal },
    { code: "telemetry.captureError(error, { route: '/items' });", options: personal },
    { code: "analytics.capture('item_saved', { count });", options: personal },
    { code: 'items.push(accessToken);', options: personal },
    { code: 'logger.info(item.ownerName);', options: personal },
    { code: 'telemetry.captureError(error, { kind: error.name });', options: personal },
    'Math.log(tokenCount);',
    { code: 'reporter.captureException(error, { route });', options: personal },
    { code: "analytics.capture({ name: 'item_saved' });", options: personal },
  ],
  invalid: [
    { code: 'console.log(accessToken);', errors: [{ message: /^'accessToken' is a secret/u }] },
    {
      code: 'this.logger.info(user.name);',
      options: personal,
      errors: [{ message: /^'name' is a secret/u }],
    },
    {
      code: 'console.debug(`signed in with ${session.refresh_token}`);',
      errors: [{ messageId: 'sensitive' }],
    },
    {
      code: "logger.warn('sign-in', { password });",
      errors: [{ messageId: 'sensitive', data: { name: 'password' } }],
    },
    {
      code: 'telemetry.captureError(error, { authorization: header });',
      errors: [{ messageId: 'sensitive', data: { name: 'authorization' } }],
    },
    ...['captureError', 'captureException', 'captureMessage'].map((method) => ({
      code: `reporter.${method}(error, { password });`,
      errors: [{ messageId: 'sensitive', data: { name: 'password' } }],
    })),
    {
      code: "analytics.capture('item_saved', { ownerId: item.ownerId });",
      options: personal,
      errors: [{ messageId: 'sensitive', data: { name: 'ownerId' } }],
    },
    {
      code: 'analytics.capture({ name: profile });',
      options: personal,
      errors: [{ message: /^'name' is a secret/u }],
    },
    {
      code: 'console.info(user.email);',
      options: personal,
      errors: [{ messageId: 'sensitive', data: { name: 'email' } }],
    },
  ],
});

tester.run('no-async-storage-secret', sensitiveData.rules['no-async-storage-secret'], {
  valid: [
    "AsyncStorage.setItem('theme', mode);",
    "AsyncStorage.getItem('refresh_token');",
    "SecureStore.setItemAsync('refresh_token', refreshToken);",
    { code: `${IMPORT} Storage.setItem('theme', mode);`, filename: 'src/theme.ts' },
  ],
  invalid: [
    {
      code: "AsyncStorage.setItem('refresh_token', value);",
      errors: [{ message: /^'refresh_token' looks like a secret/u }],
    },
    {
      code: `${IMPORT} Storage.setItem('k', accessToken);`,
      filename: 'src/theme.ts',
      errors: [{ messageId: 'secret' }],
    },
    {
      code: `${IMPORT} export const port = { set: (key, value) => Storage.setItem(key, value) };`,
      filename: 'src/auth-storage.ts',
      errors: [{ messageId: 'credentialFile' }],
    },
    {
      code: 'AsyncStorage.setItem(key, accessToken);',
      errors: [{ messageId: 'secret', data: { name: 'accessToken' } }],
    },
    {
      code: 'AsyncStorage.mergeItem(`${prefix}.password`, value);',
      errors: [{ messageId: 'secret' }],
    },
    {
      code: "AsyncStorage.multiSet([['session', JSON.stringify({ apiKey })]]);",
      errors: [{ messageId: 'secret', data: { name: 'apiKey' } }],
    },
  ],
});

const INVENTORY = `[tables.items]
purpose = "service"
erasure = { delete = "DELETE FROM items WHERE personal = true" }

[tables.items.columns]
id = { category = "identifier", personal = false }
owner_id = { category = "user-id", personal = true }
name = { category = "user-content", personal = true }

[tables.sync_revisions.columns]
revision = { category = "operational", personal = false }
subject = { category = "user-id", personal = true }

[tables.profiles.columns.birth_date]
category = "health"
personal = true

[tables.profiles.columns.locale]
category = "operational"
personal = false
`;

test('personal fields come from inventory columns marked personal', () => {
  assert.deepEqual(personalFields(INVENTORY), ['birth_date', 'name', 'owner_id', 'subject']);
});

test('a product without an inventory has no personal fields', (context) => {
  const directory = mkdtempSync(join(tmpdir(), 'inventory-'));
  context.after(() => rmSync(directory, { recursive: true, force: true }));
  assert.deepEqual(readPersonalFields(join(directory, 'data-inventory.toml')), []);
  writeFileSync(join(directory, 'data-inventory.toml'), INVENTORY);
  assert.deepEqual(readPersonalFields(join(directory, 'data-inventory.toml')), [
    'birth_date',
    'name',
    'owner_id',
    'subject',
  ]);
});
{% if context.auth_enabled %}
test('the report of blocked local data passes in a product with a personal column "state"', async () => {
  const root = join(import.meta.dirname, '..');
  const file = join(root, 'src/local-data-failure.ts');
  const { languageOptions } = await new ESLint({ cwd: root }).calculateConfigForFile(file);
  const findings = new Linter().verify(
    readFileSync(file, 'utf8'),
    {
      files: ['**/*.ts'],
      languageOptions: { parser: languageOptions.parser },
      plugins: { 'sensitive-data': sensitiveData },
      rules: { 'sensitive-data/no-sensitive-log': ['error', { personalFields: ['state'] }] },
    },
    'local-data-failure.ts',
  );
  assert.deepEqual(findings, []);
});
{% endif %}