import { existsSync } from 'node:fs';
import { createRequire } from 'node:module';
import { fileURLToPath, pathToFileURL } from 'node:url';

const PLAYWRIGHT_PACKAGE = '@playwright/test';
const PLAYWRIGHT_DIRECTORIES = ['web', 'mobile', 'e2e', '.'];
const OVERLAY_THEME_DIRECTORY = 'keycloak/themes/baukit-accessible-test';
const PASSWORD_FIELDS = ['password', 'password-confirm'];
const FORMAL_GERMAN = /(?<!\p{L})(?:Sie|Ihnen|Ihr(?:e[mnrs]?)?)(?!\p{L})/u;
const TEXTS_ONLY_TEMPLATES_NAME = ['languages'];

/** The path of the product's own Playwright, whichever app installs it. */
export function playwrightEntry(root) {
  for (const directory of PLAYWRIGHT_DIRECTORIES) {
    try {
      return createRequire(new URL(`${directory}/package.json`, root)).resolve(PLAYWRIGHT_PACKAGE);
    } catch (error) {
      if (error.code !== 'MODULE_NOT_FOUND') throw error;
    }
  }
  throw new Error(
    `${PLAYWRIGHT_PACKAGE} is not installed in ${PLAYWRIGHT_DIRECTORIES.join(', ')}. ` +
      'Add it to the devDependencies of one of them and install',
  );
}

/** The command line program of the Playwright that the browser test loads. */
export function playwrightProgram(root) {
  return fileURLToPath(new URL('cli.js', pathToFileURL(playwrightEntry(root))));
}

export function requireOverlayTheme(root) {
  const file = new URL(`${OVERLAY_THEME_DIRECTORY}/login/theme.properties`, root);
  if (existsSync(file)) return;
  throw new Error(
    `The theme directory ${fileURLToPath(new URL(OVERLAY_THEME_DIRECTORY, root))} is missing. ` +
      'The child theme test needs it. Copy it from ' +
      `templates/backend/__auth__/${OVERLAY_THEME_DIRECTORY} in baukit`,
  );
}

/** The first web redirect address the client allows, without its trailing wildcard. */
export function redirectAddress(client) {
  const root = client.rootUrl ?? '';
  for (const pattern of client.redirectUris ?? []) {
    const address = (pattern.startsWith('/') ? `${root}${pattern}` : pattern).replace(/\*$/u, '');
    if (/^https?:\/\//u.test(address)) return address;
  }
  throw new Error(`Client ${client.clientId} has no http or https redirect address`);
}

function isRequiredFromUser(attribute, scopes) {
  const { required, permissions } = attribute;
  if (!required || !permissions?.edit?.includes('user')) return false;
  if (required.roles?.length > 0 && !required.roles.includes('user')) return false;
  return !(required.scopes?.length > 0) || required.scopes.some((scope) => scopes.includes(scope));
}

/**
 * Whether the registration form has the password fields. A realm that confirms the e-mail address
 * asks for the password after it, unless the password step of the flow says otherwise, see
 * https://github.com/keycloak/keycloak/blob/26.8.4/services/src/main/java/org/keycloak/authentication/forms/RegistrationPassword.java
 */
function asksForPassword({ realm, passwordStep, requiredActions }) {
  if (!passwordStep || passwordStep.requirement === 'DISABLED') return false;
  if (passwordStep.config?.always_set_password_on_register_form === 'true') return true;
  const confirmsEmail = requiredActions.some(
    ({ alias, defaultAction }) => alias === 'VERIFY_EMAIL' && defaultAction,
  );
  return !realm.verifyEmail && !confirmsEmail;
}

/** The names of the fields the registration form must require, from the settings of the realm. */
export function requiredRegistrationFields(settings) {
  const { realm, profile, scopes } = settings;
  const identifier = realm.registrationEmailAsUsername ? 'email' : 'username';
  const attributes = profile.attributes
    .filter((attribute) => isRequiredFromUser(attribute, scopes))
    .map((attribute) => attribute.name)
    .filter((name) => name !== 'username');
  const passwords = asksForPassword(settings) ? PASSWORD_FIELDS : [];
  return [...new Set([identifier, ...attributes, ...passwords])].sort();
}

/** What keeps the registration form from telling every user which fields are required. */
export function requiredFieldProblems(expected, controls) {
  const problems = [];
  for (const name of expected) {
    const matching = controls.filter((control) => control.name === name);
    if (matching.length === 0) problems.push(`${name}: the form has no such field`);
    for (const control of matching) {
      if (!control.marked) problems.push(`${name}: the label has no required mark`);
      if (!control.required) problems.push(`${name}: the field is not required`);
      if (!control.ariaRequired) problems.push(`${name}: aria-required is not true`);
      if (!control.accessibleName) problems.push(`${name}: the field has no accessible name`);
    }
  }
  for (const { name, required } of controls) {
    if (required && !expected.includes(name)) {
      problems.push(`${name}: the form requires it, the realm does not`);
    }
  }
  return problems;
}

/** The German texts that address the person with "Sie", each as `key=text`. */
export function formalGermanTexts(texts) {
  return Object.entries(texts)
    .filter(([, text]) => FORMAL_GERMAN.test(text))
    .map(([key, text]) => `${key}=${text}`);
}

/** The keys our theme sets although Keycloak neither has the text nor asks for it. */
export function unknownTextKeys(ours, keycloaks) {
  return Object.keys(ours).filter(
    (key) => !(key in keycloaks) && !TEXTS_ONLY_TEMPLATES_NAME.includes(key),
  );
}
