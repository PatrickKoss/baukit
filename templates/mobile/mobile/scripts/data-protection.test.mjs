import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';

import { prebuiltProblems } from './check-data-protection.mjs';

const require = createRequire(import.meta.url);
const PLUGIN_FILE = require.resolve('../plugins/with-data-protection.cjs');
const plugin = require(PLUGIN_FILE);
const RELEASE_CONFIG = `app/src/main/res/xml/${plugin.NETWORK_SECURITY_CONFIG}.xml`;
const PROTECTION_KEY = 'com.apple.developer.default-data-protection';
const COMPLETE_PROTECTION = { [PROTECTION_KEY]: 'NSFileProtectionComplete' };
const DEBUG_CONFIG = `app/src/debug/res/xml/${plugin.NETWORK_SECURITY_CONFIG}.xml`;

function prebuildManifest() {
  return {
    manifest: {
      application: [{ $: { 'android:name': '.MainApplication', 'android:allowBackup': 'true' } }],
    },
  };
}

function manifestXml(application) {
  const attributes = Object.entries(application)
    .map(([name, value]) => `${name}="${value}"`)
    .join(' ');
  return `<manifest xmlns:android="http://schemas.android.com/apk/res/android"><application ${attributes}/></manifest>`;
}

function entitlementsXml(entitlements) {
  const entries = Object.entries(entitlements)
    .map(([key, value]) => `<key>${key}</key>\n  <string>${value}</string>`)
    .join('\n  ');
  return `<plist version="1.0"><dict>\n  ${entries}\n</dict></plist>`;
}

function pluginOutput({ cleartextTraffic = false } = {}) {
  const application = plugin.applyAndroidManifest(prebuildManifest()).manifest.application[0].$;
  const files = plugin.androidResourceFiles({ cleartextTraffic });
  return {
    android: { manifestXml: manifestXml(application), releaseNetworkConfig: files[RELEASE_CONFIG] },
  };
}

test('the plugin output passes the data-protection check', () => {
  assert.deepEqual(plugin.dataProtectionProblems(pluginOutput()), []);
});

test('release builds trust system CAs only and debug builds may add user CAs', () => {
  const files = plugin.androidResourceFiles({ cleartextTraffic: false });
  assert.doesNotMatch(files[RELEASE_CONFIG], /src="user"/u);
  assert.match(files[RELEASE_CONFIG], /cleartextTrafficPermitted="false"/u);
  assert.match(files[DEBUG_CONFIG], /src="user"/u);
});

test('a QA build may send cleartext to local services but still trusts system CAs only', () => {
  const output = pluginOutput({ cleartextTraffic: true });
  assert.match(output.android.releaseNetworkConfig, /cleartextTrafficPermitted="true"/u);
  assert.deepEqual(plugin.dataProtectionProblems({ ...output, cleartextTraffic: true }), []);
  assert.deepEqual(plugin.dataProtectionProblems({ ...output, cleartextTraffic: false }), [
    'the release network security config must refuse cleartext traffic',
  ]);
});

test("Expo's default manifest fails on backups and the missing network security config", () => {
  const output = pluginOutput();
  const problems = plugin.dataProtectionProblems({
    android: {
      ...output.android,
      manifestXml: manifestXml(prebuildManifest().manifest.application[0].$),
    },
  });
  assert.deepEqual(problems, [
    'android:allowBackup must be "false"',
    'android:fullBackupContent must exclude app data from backups',
    'android:dataExtractionRules must exclude app data from cloud backup and device transfer',
    'android:networkSecurityConfig must point at the release network security config',
  ]);
});

test('a release config that trusts user CAs fails', () => {
  const output = pluginOutput();
  const releaseNetworkConfig = output.android.releaseNetworkConfig.replace(
    '<certificates src="system" />',
    '<certificates src="system" />\n      <certificates src="user" />',
  );
  assert.deepEqual(
    plugin.dataProtectionProblems({ android: { ...output.android, releaseNetworkConfig } }),
    ['the release network security config must not trust user-installed CAs'],
  );
});

function writeTree(root, files) {
  for (const [relative, contents] of Object.entries(files)) {
    mkdirSync(dirname(join(root, relative)), { recursive: true });
    writeFileSync(join(root, relative), contents);
  }
}

test('the prebuild check reads the generated android and ios projects', (context) => {
  const root = mkdtempSync(join(tmpdir(), 'data-protection-'));
  context.after(() => rmSync(root, { recursive: true, force: true }));
  const output = pluginOutput();
  writeTree(root, {
    'android/app/src/main/AndroidManifest.xml': output.android.manifestXml,
    [`android/${RELEASE_CONFIG}`]: output.android.releaseNetworkConfig,
  });
  assert.deepEqual(prebuiltProblems(root, 'android', {}), []);

  writeTree(root, {
    'android/app/src/main/AndroidManifest.xml': manifestXml({ 'android:allowBackup': 'true' }),
  });
  assert.equal(prebuiltProblems(root, 'android', {}).length, 4);
  assert.throws(() => prebuiltProblems(root, 'web', {}), /android or ios/u);
});

function iosProduct(context, pluginOptions, entitlements) {
  const root = mkdtempSync(join(tmpdir(), 'data-protection-ios-'));
  context.after(() => rmSync(root, { recursive: true, force: true }));
  const plugins = [['./plugins/with-data-protection.cjs', pluginOptions]];
  writeTree(root, {
    'package.json': '{}',
    'app.config.js': `module.exports = ${JSON.stringify({ name: 'product', slug: 'product', plugins })};`,
    'plugins/with-data-protection.cjs': `module.exports = require(${JSON.stringify(PLUGIN_FILE)});`,
    'ios/product/product.entitlements': entitlementsXml(entitlements),
    'ios/Pods/Other/other.entitlements': entitlementsXml(COMPLETE_PROTECTION),
  });
  return root;
}

test('a default product gets no iOS file protection entitlement and passes', (context) => {
  const entitlements = plugin.applyEntitlements({}, { iosCompleteFileProtection: false });
  assert.deepEqual(entitlements, {});
  assert.deepEqual(
    prebuiltProblems(iosProduct(context, { cleartextTraffic: false }, entitlements), 'ios', {}),
    [],
  );
});

test('a product that opted in to complete file protection needs the entitlement', (context) => {
  const optedIn = { iosCompleteFileProtection: true };
  const entitlements = plugin.applyEntitlements({}, optedIn);
  assert.deepEqual(entitlements, COMPLETE_PROTECTION);
  assert.deepEqual(prebuiltProblems(iosProduct(context, optedIn, entitlements), 'ios', {}), []);

  const weaker = { [PROTECTION_KEY]: 'NSFileProtectionCompleteUntilFirstUserAuthentication' };
  for (const broken of [{}, weaker]) {
    assert.deepEqual(prebuiltProblems(iosProduct(context, optedIn, broken), 'ios', {}), [
      `${PROTECTION_KEY} must be NSFileProtectionComplete`,
    ]);
  }
});
