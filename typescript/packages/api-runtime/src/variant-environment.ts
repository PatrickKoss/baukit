const VARIANT_VARIABLE = 'APP_VARIANT';
const PUBLIC_PREFIX = 'EXPO_PUBLIC_';
const DOTENV_SWITCH = 'EXPO_NO_DOTENV';

/** The public variables that `buildVariantFrom` reads. */
const VARIANT_INPUTS = [
  'EXPO_PUBLIC_API_URL',
  'EXPO_PUBLIC_LAB_OIDC_ISSUER',
  'EXPO_PUBLIC_LAB_OIDC_CLIENT_ID',
];

/**
 * Expo lists the variables it took from env files in this variable:
 * https://github.com/expo/expo/blob/sdk-57/packages/%40expo/env/src/index.ts
 */
const LOADED_MARKER = '__EXPO_ENV_LOADED';

/**
 * `getAppConfig.js`, which the Gradle and Xcode builds run, loads env files without the marker. The
 * values from before the load are then only in this map:
 * https://github.com/expo/expo/blob/sdk-57/packages/%40expo/env/src/index.ts
 */
const ORIGINALS_KEY = Symbol.for('@expo/env.originalEnvBackup.v1');

type MutableEnvironment = Record<string, string | undefined>;

export interface VariantEnvironmentOptions {
  /** The `EXPO_PUBLIC_*` variables a variant build takes from the shell, besides those of `buildVariantFrom`. */
  readonly publicInputs: readonly string[];
}

function parsedJson(value: string): unknown {
  try {
    return JSON.parse(value);
  } catch (cause) {
    throw new Error(`${LOADED_MARKER} must be a JSON list, got "${value}"`, { cause });
  }
}

function markedNames(environment: MutableEnvironment): string[] {
  const marker = environment[LOADED_MARKER] ?? '';
  if (marker === '') return [];
  const names = parsedJson(marker);
  if (!Array.isArray(names)) {
    throw new Error(`${LOADED_MARKER} must be a JSON list, got "${marker}"`);
  }
  return names.filter((name) => typeof name === 'string');
}

function namesUnsetBeforeLoad(environment: MutableEnvironment): string[] {
  const backups: unknown = Reflect.get(globalThis, ORIGINALS_KEY);
  const originals: unknown = backups instanceof WeakMap ? backups.get(environment) : undefined;
  if (!(originals instanceof Map)) return [];
  return [...originals].flatMap(([name, original]: [unknown, unknown]) =>
    typeof name === 'string' && original === undefined ? [name] : [],
  );
}

/**
 * Makes a build with `APP_VARIANT` read its settings from the shell only. It removes what Expo
 * loaded from `.env` files and every `EXPO_PUBLIC_*` variable that is no input of the variant, and
 * sets `EXPO_NO_DOTENV`, so the Gradle and Xcode builds it starts load no env file either. A build
 * without `APP_VARIANT` keeps its environment.
 *
 * Call it in `app.config.ts` and `metro.config.js` before anything reads `process.env`.
 */
export function isolateVariantEnvironment(
  environment: MutableEnvironment,
  { publicInputs }: VariantEnvironmentOptions,
): void {
  if ((environment[VARIANT_VARIABLE]?.trim() ?? '') === '') return;
  const fromFiles = new Set([...markedNames(environment), ...namesUnsetBeforeLoad(environment)]);
  fromFiles.delete(LOADED_MARKER);
  if (fromFiles.has(VARIANT_VARIABLE)) {
    throw new Error(`An env file sets ${VARIANT_VARIABLE}. Remove it and set it in the shell.`);
  }
  const inputs = new Set([...VARIANT_INPUTS, ...publicInputs]);
  for (const name of Object.keys(environment)) {
    if (fromFiles.has(name) || (name.startsWith(PUBLIC_PREFIX) && !inputs.has(name))) {
      Reflect.deleteProperty(environment, name);
    }
  }
  environment[DOTENV_SWITCH] = '1';
}

/**
 * Names the Metro cache of this build. Metro stores transformed files with the `EXPO_PUBLIC_*`
 * values already in them, and on the web also with the public app config, but keys them on neither.
 * A build with another sign-in host or app version would take the old one from the cache.
 *
 * `appConfig` is the `exp` that `getConfig(projectRoot, { isPublicConfig: true, skipPlugins: true })`
 * of `expo/config` returns. Both inputs are public: they end up in the bundle.
 */
export function variantCacheVersion(
  environment: Readonly<Record<string, string | undefined>>,
  appConfig?: unknown,
): string {
  const variant = environment[VARIANT_VARIABLE]?.trim() ?? '';
  const values = Object.entries(environment)
    .filter(([name]) => name.startsWith(PUBLIC_PREFIX))
    .sort(([left], [right]) => (left < right ? -1 : 1));
  return JSON.stringify([variant, values, appConfig]);
}
