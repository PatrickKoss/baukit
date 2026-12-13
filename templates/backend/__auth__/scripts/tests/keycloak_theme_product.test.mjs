import assert from 'node:assert/strict';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { pathToFileURL } from 'node:url';

import {
  playwrightEntry,
  redirectAddress,
  requiredFieldProblems,
  requiredRegistrationFields,
  requireOverlayTheme,
} from '../keycloak-theme-product.mjs';

async function productWith(context, files) {
  const directory = await mkdtemp(join(tmpdir(), 'keycloak-theme-product-'));
  context.after(() => rm(directory, { recursive: true }));
  for (const [path, content] of Object.entries(files)) {
    await mkdir(join(directory, path, '..'), { recursive: true });
    await writeFile(join(directory, path), content);
  }
  return pathToFileURL(`${directory}/`);
}

function attribute(name, required, edit = ['admin', 'user']) {
  return { name, ...(required ? { required } : {}), permissions: { edit } };
}

const FORM = ['email', 'password', 'password-confirm', 'username'].map((name) => ({
  name,
  marked: true,
  required: true,
  ariaRequired: true,
  accessibleName: name,
}));
const FIELDS = FORM.map((control) => control.name);

for (const app of ['web', 'mobile', 'e2e', '.']) {
  test(`Playwright loads from ${app}`, async (context) => {
    const path = join(app, 'node_modules/@playwright/test');
    const root = await productWith(context, {
      [`${path}/package.json`]: '{"main": "index.js"}',
      [`${path}/index.js`]: '',
    });
    assert.ok(playwrightEntry(root).endsWith(join(path, 'index.js')));
  });
}

test('a product without Playwright learns where to install it', async (context) => {
  const root = await productWith(context, {});
  assert.throws(() => playwrightEntry(root), /@playwright\/test is not installed in web, mobile/u);
});

test('a product without the child theme learns where to copy it from', async (context) => {
  const properties = 'keycloak/themes/baukit-accessible-test/login/theme.properties';
  requireOverlayTheme(await productWith(context, { [properties]: 'parent=baukit-accessible' }));

  const root = await productWith(context, {});
  assert.throws(
    () => requireOverlayTheme(root),
    /keycloak\/themes\/baukit-accessible-test is missing.*templates\/backend\/__auth__\/keycloak\/themes\/baukit-accessible-test in baukit/u,
  );
});

test("the redirect address is the client's first web address", () => {
  const clientId = 'app-web';
  assert.equal(
    redirectAddress({ clientId, redirectUris: ['app://callback', 'http://localhost:5673/*'] }),
    'http://localhost:5673/',
  );
  assert.equal(
    redirectAddress({ clientId, rootUrl: 'https://app.example.test', redirectUris: ['/*'] }),
    'https://app.example.test/',
  );
  assert.throws(
    () => redirectAddress({ clientId, redirectUris: ['app://callback'] }),
    /Client app-web has no http or https redirect address/u,
  );
});

test('the required fields follow the user profile of the realm', () => {
  const user = { roles: ['user'] };
  const profile = {
    attributes: [
      attribute('username'),
      attribute('email', user),
      attribute('firstName'),
      attribute('staffNumber', { roles: ['admin'] }),
      attribute('readOnly', user, ['admin']),
      attribute('phone', { roles: ['user'], scopes: ['phone'] }),
    ],
  };
  assert.deepEqual(requiredRegistrationFields({ realm: {}, profile, scopes: ['openid'] }), FIELDS);
  assert.deepEqual(
    requiredRegistrationFields({
      realm: { registrationEmailAsUsername: true },
      profile,
      scopes: ['phone'],
    }),
    ['email', 'password', 'password-confirm', 'phone'],
  );
});

test('a form that marks and names every required field has no problems', () => {
  const optional = { name: 'nickname', marked: false, required: false };
  assert.deepEqual(requiredFieldProblems(FIELDS, [...FORM, optional]), []);
});

for (const [field, problem] of [
  ['marked', 'email: the label has no required mark'],
  ['required', 'email: the field is not required'],
  ['ariaRequired', 'email: aria-required is not true'],
  ['accessibleName', 'email: the field has no accessible name'],
]) {
  test(`one field without ${field} is a problem`, () => {
    const controls = FORM.map((control) =>
      control.name === 'email' ? { ...control, [field]: false } : control,
    );
    assert.deepEqual(requiredFieldProblems(FIELDS, controls), [problem]);
  });
}

test('a missing field and a field required without reason are problems', () => {
  const extra = { ...FORM[0], name: 'nickname' };
  assert.deepEqual(requiredFieldProblems(FIELDS, [...FORM.slice(1), extra]), [
    'email: the form has no such field',
    'nickname: the form requires it, the user profile does not',
  ]);
});
