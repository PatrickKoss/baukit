import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { copyFile, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { focusRingProblems } from '../keycloak-theme-focus.browser.mjs';
import {
  formalGermanTexts,
  playwrightEntry,
  redirectAddress,
  requiredFieldProblems,
  requiredRegistrationFields,
  requireOverlayTheme,
  unknownTextKeys,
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

test('Chromium comes from the Playwright of the product, whichever app installs it', async (context) => {
  const playwright = 'mobile/node_modules/@playwright/test';
  const root = await productWith(context, {
    [`${playwright}/package.json`]: '{"main": "index.js"}',
    [`${playwright}/index.js`]: '',
    [`${playwright}/cli.js`]: 'console.log(process.argv.slice(2).join(" ")); process.exitCode = 3;',
  });
  for (const script of ['keycloak-theme-chromium.mjs', 'keycloak-theme-product.mjs']) {
    await mkdir(new URL('scripts/', root), { recursive: true });
    await copyFile(new URL(`../${script}`, import.meta.url), new URL(`scripts/${script}`, root));
  }
  const program = fileURLToPath(new URL('scripts/keycloak-theme-chromium.mjs', root));
  const run = spawnSync(process.execPath, [program], { encoding: 'utf8' });
  assert.equal(run.stdout, 'install chromium\n');
  assert.equal(run.status, 3);
});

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

const USER = { roles: ['user'] };
const SETTINGS = {
  realm: {},
  profile: { attributes: [attribute('username'), attribute('email', USER)] },
  scopes: ['openid'],
  passwordStep: { requirement: 'REQUIRED' },
  requiredActions: [{ alias: 'VERIFY_EMAIL', defaultAction: false }],
};

test('the required fields follow the user profile of the realm', () => {
  const profile = {
    attributes: [
      attribute('username'),
      attribute('email', USER),
      attribute('firstName'),
      attribute('staffNumber', { roles: ['admin'] }),
      attribute('readOnly', USER, ['admin']),
      attribute('phone', { roles: ['user'], scopes: ['phone'] }),
    ],
  };
  assert.deepEqual(requiredRegistrationFields({ ...SETTINGS, profile }), FIELDS);
  assert.deepEqual(
    requiredRegistrationFields({
      ...SETTINGS,
      realm: { registrationEmailAsUsername: true },
      profile,
      scopes: ['phone'],
    }),
    ['email', 'password', 'password-confirm', 'phone'],
  );
});

const VERIFY_BY_DEFAULT = [{ alias: 'VERIFY_EMAIL', defaultAction: true }];
const ALWAYS_ASK = {
  requirement: 'REQUIRED',
  config: { always_set_password_on_register_form: 'true' },
};

for (const [name, changes, asks] of [
  ['a realm that confirms no address', {}, true],
  ['a realm with verifyEmail', { realm: { verifyEmail: true } }, false],
  ['VERIFY_EMAIL as a default action', { requiredActions: VERIFY_BY_DEFAULT }, false],
  [
    'verifyEmail and a password step that always asks',
    { realm: { verifyEmail: true }, passwordStep: ALWAYS_ASK },
    true,
  ],
  ['a flow without the password step', { passwordStep: undefined }, false],
  ['a disabled password step', { passwordStep: { requirement: 'DISABLED' } }, false],
]) {
  test(`${name}: the registration ${asks ? 'asks' : 'does not ask'} for a password`, () => {
    assert.deepEqual(
      requiredRegistrationFields({ ...SETTINGS, ...changes }),
      asks ? FIELDS : ['email', 'username'],
    );
  });
}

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
    'nickname: the form requires it, the realm does not',
  ]);
});

test("the browser's ring beside the theme's is a problem outside forced colors", () => {
  const rings = ["the theme's on span", "the browser's on input#username"];
  const controls = [
    { name: 'input username', rings },
    { name: 'button show', rings: rings.slice(0, 1) },
  ];
  assert.deepEqual(focusRingProblems(controls, false), [
    "input username: 2 focus rings, the theme's on span and the browser's on input#username",
  ]);
  assert.deepEqual(focusRingProblems(controls, true), []);
});

test('a control without a ring is a problem in forced colors', () => {
  const controls = [{ name: 'button show', rings: [] }];
  assert.deepEqual(focusRingProblems(controls, true), [
    'button show: no focus ring in forced colors',
  ]);
  assert.deepEqual(focusRingProblems(controls, false), []);
});

test('each form of the formal German address is found', () => {
  const formal = {
    start: 'Sie sind abgemeldet.',
    middle: 'Bitte geben Sie ein Passwort ein.',
    possessive: 'Bei Ihrem Konto anmelden',
    dative: 'Wir senden Ihnen eine E-Mail.',
    quoted: '»Ihr« Konto',
  };
  const others = {
    informal: 'Bei deinem Konto anmelden',
    plural: 'Drucke sie aus und bewahre ihre Kopie auf.',
    partOfWord: 'Siegel und Ihringen',
  };
  assert.deepEqual(
    formalGermanTexts({ ...formal, ...others }),
    Object.entries(formal).map(([key, text]) => `${key}=${text}`),
  );
});

for (const [type, text] of [
  ['login', 'loginAccountTitle=Bei deinem Konto anmelden'],
  ['email', 'executeActionsSubject=Aktualisiere dein Konto'],
]) {
  test(`the German ${type} texts of the theme address the person with "du"`, async () => {
    const file = new URL(
      `../../keycloak/themes/baukit-accessible/${type}/messages/messages_de.properties`,
      import.meta.url,
    );
    const lines = (await readFile(file, 'utf8')).split('\n').filter(Boolean);
    assert.ok(lines.includes(text));
    assert.deepEqual(formalGermanTexts({ ...lines }), []);
  });
}

test('a text that Keycloak does not know is reported, the name of the language menu is not', () => {
  const ours = { languages: 'Sprachen', loginAccountTitle: 'a', loginAcountTitle: 'b' };
  assert.deepEqual(unknownTextKeys(ours, { loginAccountTitle: 'A' }), ['loginAcountTitle']);
});
