import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { test } from "node:test";

import { prebuiltProblems } from "./check-data-protection.mjs";

const plugin = createRequire(import.meta.url)("../plugins/with-data-protection.cjs");
const RELEASE_CONFIG = `app/src/main/res/xml/${plugin.NETWORK_SECURITY_CONFIG}.xml`;
const DEBUG_CONFIG = `app/src/debug/res/xml/${plugin.NETWORK_SECURITY_CONFIG}.xml`;

function prebuildManifest() {
  return { manifest: { application: [{ $: { "android:name": ".MainApplication", "android:allowBackup": "true" } }] } };
}

function manifestXml(application) {
  const attributes = Object.entries(application)
    .map(([name, value]) => `${name}="${value}"`)
    .join(" ");
  return `<manifest xmlns:android="http://schemas.android.com/apk/res/android"><application ${attributes}/></manifest>`;
}

function entitlementsXml(entitlements) {
  const entries = Object.entries(entitlements)
    .map(([key, value]) => `<key>${key}</key>\n  <string>${value}</string>`)
    .join("\n  ");
  return `<plist version="1.0"><dict>\n  ${entries}\n</dict></plist>`;
}

function pluginOutput({ cleartextTraffic = false } = {}) {
  const application = plugin.applyAndroidManifest(prebuildManifest()).manifest.application[0].$;
  const files = plugin.androidResourceFiles({ cleartextTraffic });
  return {
    android: { manifestXml: manifestXml(application), releaseNetworkConfig: files[RELEASE_CONFIG] },
    ios: { entitlementsXml: entitlementsXml(plugin.applyEntitlements({})) },
  };
}

test("the plugin output passes the data-protection check", () => {
  assert.deepEqual(plugin.dataProtectionProblems(pluginOutput()), []);
});

test("release builds trust system CAs only and debug builds may add user CAs", () => {
  const files = plugin.androidResourceFiles({ cleartextTraffic: false });
  assert.doesNotMatch(files[RELEASE_CONFIG], /src="user"/u);
  assert.match(files[RELEASE_CONFIG], /cleartextTrafficPermitted="false"/u);
  assert.match(files[DEBUG_CONFIG], /src="user"/u);
});

test("a QA build may send cleartext to local services but still trusts system CAs only", () => {
  const output = pluginOutput({ cleartextTraffic: true });
  assert.match(output.android.releaseNetworkConfig, /cleartextTrafficPermitted="true"/u);
  assert.deepEqual(plugin.dataProtectionProblems({ ...output, cleartextTraffic: true }), []);
  assert.deepEqual(plugin.dataProtectionProblems({ ...output, cleartextTraffic: false }), [
    "the release network security config must refuse cleartext traffic",
  ]);
});

test("Expo's default manifest fails on backups and the missing network security config", () => {
  const output = pluginOutput();
  const problems = plugin.dataProtectionProblems({
    android: { ...output.android, manifestXml: manifestXml(prebuildManifest().manifest.application[0].$) },
  });
  assert.deepEqual(problems, [
    'android:allowBackup must be "false"',
    "android:fullBackupContent must exclude app data from backups",
    "android:dataExtractionRules must exclude app data from cloud backup and device transfer",
    "android:networkSecurityConfig must point at the release network security config",
  ]);
});

test("a release config that trusts user CAs fails", () => {
  const output = pluginOutput();
  const releaseNetworkConfig = output.android.releaseNetworkConfig.replace(
    '<certificates src="system" />',
    '<certificates src="system" />\n      <certificates src="user" />',
  );
  assert.deepEqual(plugin.dataProtectionProblems({ android: { ...output.android, releaseNetworkConfig } }), [
    "the release network security config must not trust user-installed CAs",
  ]);
});

test("iOS entitlements without complete file protection fail", () => {
  const weaker = entitlementsXml({ "com.apple.developer.default-data-protection": "NSFileProtectionCompleteUntilFirstUserAuthentication" });
  assert.deepEqual(plugin.dataProtectionProblems({ ios: { entitlementsXml: weaker } }), [
    "com.apple.developer.default-data-protection must be NSFileProtectionComplete",
  ]);
});

function writeTree(root, files) {
  for (const [relative, contents] of Object.entries(files)) {
    mkdirSync(dirname(join(root, relative)), { recursive: true });
    writeFileSync(join(root, relative), contents);
  }
}

test("the prebuild check reads the generated android and ios projects", (context) => {
  const root = mkdtempSync(join(tmpdir(), "data-protection-"));
  context.after(() => rmSync(root, { recursive: true, force: true }));
  const output = pluginOutput();
  writeTree(root, {
    "android/app/src/main/AndroidManifest.xml": output.android.manifestXml,
    [`android/${RELEASE_CONFIG}`]: output.android.releaseNetworkConfig,
    "ios/product/product.entitlements": output.ios.entitlementsXml,
    "ios/Pods/Other/other.entitlements": "<plist/>",
  });
  assert.deepEqual(prebuiltProblems(root, "android", {}), []);
  assert.deepEqual(prebuiltProblems(root, "ios", {}), []);

  writeTree(root, {
    "android/app/src/main/AndroidManifest.xml": manifestXml({ "android:allowBackup": "true" }),
    "ios/product/product.entitlements": "<plist><dict/></plist>",
  });
  assert.equal(prebuiltProblems(root, "android", {}).length, 4);
  assert.deepEqual(prebuiltProblems(root, "ios", {}), [
    "com.apple.developer.default-data-protection must be NSFileProtectionComplete",
  ]);
  assert.throws(() => prebuiltProblems(root, "web", {}), /android or ios/u);
});
