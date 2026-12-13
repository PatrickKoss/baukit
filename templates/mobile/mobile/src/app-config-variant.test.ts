import type { ConfigContext, ExpoConfig } from 'expo/config';

import packageJson from '../package.json';
import { {% if context.auth_enabled %}LAB_REALM, MOBILE_OIDC_CLIENT_ID, {% endif %}PRODUCT_NAME } from './product';

const variables = [
  'NODE_ENV',
  'APP_VARIANT',
  'BAUKIT_LAB_DOMAIN',
  'BAUKIT_QA_BUILD',
  'BAUKIT_VERSION_CODE',
  'GITHUB_RUN_NUMBER',
  'EXPO_PUBLIC_API_URL',
  'EXPO_PUBLIC_LAB_OIDC_ISSUER',
  'EXPO_PUBLIC_LAB_OIDC_CLIENT_ID',
  'EXPO_PUBLIC_LOCAL_OIDC_ISSUER',
  'EXPO_PUBLIC_IMPRINT_URL',
  'EXPO_PUBLIC_PRIVACY_POLICY_URL',
  'EXPO_PUBLIC_TERMS_URL',
  'EXPO_PUBLIC_ACCESSIBILITY_URL',
];
const labDomain = 'lab.example.com';
{% if context.auth_enabled %}const labRealm = `https://id.${labDomain}/realms/${LAB_REALM}`;
{% endif %}const androidPackage = `dev.baukit.${PRODUCT_NAME.replaceAll('-', '_')}`;

type AppConfig = (context: ConfigContext) => ExpoConfig;

function configFor(environment: Record<string, string>): ExpoConfig {
  const saved = process.env;
  process.env = {
    ...Object.fromEntries(Object.entries(saved).filter(([name]) => !variables.includes(name))),
    NODE_ENV: 'production',
    ...environment,
  };
  try {
    let appConfig: AppConfig | undefined;
    jest.isolateModules(() => {
      appConfig = jest.requireActual<{ default: AppConfig }>('../app.config').default;
    });
    if (appConfig === undefined) throw new Error('app.config.ts has no default export');
    return appConfig({
      projectRoot: process.cwd(),
      staticConfigPath: null,
      packageJsonPath: null,
      config: {},
    });
  } finally {
    process.env = saved;
  }
}

describe('app config variants', () => {
  it('takes the version from package.json and the legal addresses from the environment', () => {
    const config = configFor({ EXPO_PUBLIC_IMPRINT_URL: 'https://example.test/imprint' });
    expect(config.version).toBe(packageJson.version);
    expect(config.extra?.['legal']).toEqual({
      imprint: 'https://example.test/imprint',
      privacyPolicy: '',
      terms: '',
      accessibility: '',
    });
  });

  it('keeps a plain build without a version code or badge', () => {
    const config = configFor({});
    expect(config.name).toBe(PRODUCT_NAME);
    expect(config.android).toEqual({ package: androidPackage });
    expect(config.plugins).not.toContain('./plugins/with-variant-badge.cjs');
  });

  it('protects backups and transport in every build, with cleartext only for QA', () => {
    const plugin = './plugins/with-data-protection.cjs';
    expect(configFor({}).plugins).toContainEqual([plugin, { cleartextTraffic: false }]);
    expect(configFor({ APP_VARIANT: 'dev', BAUKIT_LAB_DOMAIN: labDomain }).plugins).toContainEqual([
      plugin,
      { cleartextTraffic: false },
    ]);
    expect(configFor({ BAUKIT_QA_BUILD: '1' }).plugins).toContainEqual([
      plugin,
      { cleartextTraffic: true },
    ]);
  });

  it('starts with the UIKit scene life cycle in every build', () => {
    const plugin = ['expo-build-properties', { ios: { enableSceneSupport: true } }];
    expect(configFor({}).plugins).toContainEqual(plugin);
    expect(configFor({ BAUKIT_QA_BUILD: '1' }).plugins).toContainEqual(plugin);
  });

  it('builds dev against the testing tenant and the lab realm', () => {
    const config = configFor({
      APP_VARIANT: 'dev',
      BAUKIT_LAB_DOMAIN: labDomain,
      BAUKIT_VERSION_CODE: '31',
      EXPO_PUBLIC_API_URL: 'http://localhost:8080',
      EXPO_PUBLIC_LOCAL_OIDC_ISSUER: 'http://localhost:8180/realms/local',
    });
    expect(config.name).toBe(`${PRODUCT_NAME} Dev`);
    expect(config.scheme).toBe(`${PRODUCT_NAME}-dev`);
    expect(config.android).toEqual({ package: `${androidPackage}.dev`, versionCode: 31 });
    expect(config.plugins).toContain('./plugins/with-variant-badge.cjs');
    expect(config.extra).toMatchObject({
      apiBaseUrl: `https://${PRODUCT_NAME}-testing.${labDomain}`,
    });
{% if context.auth_oidc %}    expect(config.extra).toMatchObject({
      oidcIssuer: labRealm,
      oidcClientId: MOBILE_OIDC_CLIENT_ID,
    });
{% elif context.auth_enabled %}    expect(config.extra).toMatchObject({
      labOidcIssuer: labRealm,
      labOidcClientId: MOBILE_OIDC_CLIENT_ID,
    });
    expect(config.extra?.['localOidcIssuer']).toBeUndefined();
{% endif %}  });

  it('builds lab under the plain identity with the API URL from the environment', () => {
    const config = configFor({
      APP_VARIANT: 'lab',
      BAUKIT_LAB_DOMAIN: labDomain,
      EXPO_PUBLIC_API_URL: 'https://api.example.test',
    });
    expect(config.name).toBe(PRODUCT_NAME);
    expect(config.scheme).toBe(PRODUCT_NAME);
    expect(config.android).toEqual({ package: androidPackage, versionCode: 1 });
    expect(config.extra).toMatchObject({ apiBaseUrl: 'https://api.example.test' });
  });

  it('refuses a lab build without an API URL', () => {
    expect(() => configFor({ APP_VARIANT: 'lab', BAUKIT_LAB_DOMAIN: labDomain })).toThrow(
      'APP_VARIANT=lab needs EXPO_PUBLIC_API_URL',
    );
  });

  it('refuses a variant build without the lab domain', () => {
    expect(() => configFor({ APP_VARIANT: 'dev' })).toThrow(
      'APP_VARIANT builds need BAUKIT_LAB_DOMAIN',
    );
  });
});
