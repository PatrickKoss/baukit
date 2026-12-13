{% if context.auth_oidc %}import { isBoolean, isNonEmptyString, isRecord } from '@baukit/type-guards';
{% else %}import { isNonEmptyString, isRecord } from '@baukit/type-guards';
{% endif %}
/** The environment-specific values the web image serves at `/runtime-config.json`. */
export interface RuntimeConfig {
  readonly apiUrl: string;
  readonly posthogHost: string | undefined;
  readonly mediaOrigin: string | undefined;
  readonly suiteHubApiUrl: string | undefined;
  readonly imprintUrl: string | undefined;
  readonly privacyPolicyUrl: string | undefined;
  readonly termsUrl: string | undefined;
  readonly accessibilityUrl: string | undefined;
{% if context.auth_oidc %}  readonly oidcIssuer: string;
  readonly oidcClientId: string | undefined;
  readonly oidcAudience: string | undefined;
  readonly oidcResource: string | undefined;
  readonly oidcScopes: string | undefined;
  readonly oidcOfflineAccess: boolean | undefined;
{% elif context.auth_clerk %}  readonly clerkPublishableKey: string | undefined;
  readonly localOidcIssuer: string | undefined;
{% elif context.auth_workos %}  readonly workosClientId: string | undefined;
  readonly localOidcIssuer: string | undefined;
{% endif %}}

export const RUNTIME_CONFIG_PATH = '/runtime-config.json';

export class RuntimeConfigError extends Error {
  public override readonly name = 'RuntimeConfigError';
}

type Fields = Readonly<Record<string, unknown>>;

function optionalText(fields: Fields, key: string): string | undefined {
  const value = fields[key];
  if (value === undefined) {
    return undefined;
  }
  if (!isNonEmptyString(value)) {
    throw new RuntimeConfigError(`${key} must be a non-empty string`);
  }
  return value;
}

function isHttpUrl(value: string): boolean {
  try {
    const { protocol } = new URL(value);
    return protocol === 'https:' || protocol === 'http:';
  } catch {
    return false;
  }
}

function optionalUrl(fields: Fields, key: string): string | undefined {
  const value = optionalText(fields, key);
  if (value === undefined) {
    return undefined;
  }
  if (!isHttpUrl(value)) {
    throw new RuntimeConfigError(`${key} must be an absolute http(s) URL`);
  }
  return value;
}

function requiredUrl(fields: Fields, key: string): string {
  const value = optionalUrl(fields, key);
  if (value === undefined) {
    throw new RuntimeConfigError(`${key} is missing`);
  }
  return value;
}
{% if context.auth_oidc %}
function optionalBoolean(fields: Fields, key: string): boolean | undefined {
  const value = fields[key];
  if (value !== undefined && !isBoolean(value)) {
    throw new RuntimeConfigError(`${key} must be a boolean`);
  }
  return value;
}
{% elif context.auth_enabled %}
const LOCAL_SIGN_IN_ENVIRONMENTS: readonly unknown[] = ['local', 'testing'];

/** The local realm's issuer. Staging, production and an unnamed environment refuse it. */
function localIssuer(fields: Fields): string | undefined {
  const issuer = optionalUrl(fields, 'localOidcIssuer');
  if (issuer !== undefined && !LOCAL_SIGN_IN_ENVIRONMENTS.includes(fields['environment'])) {
    throw new RuntimeConfigError('localOidcIssuer needs a local or testing environment');
  }
  return issuer;
}
{% endif %}
/** Checks the JSON the server sent. Unknown keys stay unread, so a product can add its own. */
export function parseRuntimeConfig(value: unknown): RuntimeConfig {
  if (!isRecord(value)) {
    throw new RuntimeConfigError('the runtime config is not a JSON object');
  }
  return {
    apiUrl: requiredUrl(value, 'apiUrl'),
    posthogHost: optionalUrl(value, 'posthogHost'),
    mediaOrigin: optionalUrl(value, 'mediaOrigin'),
    suiteHubApiUrl: optionalUrl(value, 'suiteHubApiUrl'),
    imprintUrl: optionalUrl(value, 'imprintUrl'),
    privacyPolicyUrl: optionalUrl(value, 'privacyPolicyUrl'),
    termsUrl: optionalUrl(value, 'termsUrl'),
    accessibilityUrl: optionalUrl(value, 'accessibilityUrl'),
{% if context.auth_oidc %}    oidcIssuer: requiredUrl(value, 'oidcIssuer'),
    oidcClientId: optionalText(value, 'oidcClientId'),
    oidcAudience: optionalText(value, 'oidcAudience'),
    oidcResource: optionalUrl(value, 'oidcResource'),
    oidcScopes: optionalText(value, 'oidcScopes'),
    oidcOfflineAccess: optionalBoolean(value, 'oidcOfflineAccess'),
{% elif context.auth_clerk %}    clerkPublishableKey: optionalText(value, 'clerkPublishableKey'),
    localOidcIssuer: localIssuer(value),
{% elif context.auth_workos %}    workosClientId: optionalText(value, 'workosClientId'),
    localOidcIssuer: localIssuer(value),
{% endif %}  };
}

let loaded: RuntimeConfig | undefined;

/** Stores the config `main.tsx` loaded. The app modules read it when they load. */
export function setRuntimeConfig(config: RuntimeConfig): void {
  loaded = config;
}

/** The loaded config. Throws when a module reads it before `main.tsx` stored it. */
export function runtimeConfig(): RuntimeConfig {
  if (loaded === undefined) {
    throw new RuntimeConfigError('the runtime config was read before it loaded');
  }
  return loaded;
}

type ConfigFetch = (input: string, init: RequestInit) => Promise<Response>;

/** Fetches and parses `/runtime-config.json` through `fetch`, bypassing every cache. */
export async function loadRuntimeConfig(fetch: ConfigFetch): Promise<RuntimeConfig> {
  const response = await fetch(RUNTIME_CONFIG_PATH, { cache: 'no-store', credentials: 'omit' });
  if (!response.ok) {
    throw new RuntimeConfigError(`${RUNTIME_CONFIG_PATH} answered ${String(response.status)}`);
  }
  let body: unknown;
  try {
    body = await response.json();
  } catch {
    throw new RuntimeConfigError(`${RUNTIME_CONFIG_PATH} is not JSON`);
  }
  return parseRuntimeConfig(body);
}
