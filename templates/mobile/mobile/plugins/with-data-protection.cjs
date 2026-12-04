const fs = require('node:fs');
const path = require('node:path');
const {
  withAndroidManifest,
  withDangerousMod,
  withEntitlementsPlist,
} = require('expo/config-plugins');

const NETWORK_SECURITY_CONFIG = 'network_security_config';
const DATA_EXTRACTION_RULES = 'data_extraction_rules';
const BACKUP_RULES = 'backup_rules';
const IOS_DATA_PROTECTION = 'com.apple.developer.default-data-protection';
const IOS_COMPLETE_PROTECTION = 'NSFileProtectionComplete';
const PLUGIN_PATH = /(?:^|\/)with-data-protection(?:\.cjs)?$/u;
const XML_HEADER = '<?xml version="1.0" encoding="utf-8"?>';
const CREDENTIAL_DOMAINS = ['root', 'file', 'database', 'sharedpref'];
const BACKUP_DOMAINS = [
  ...CREDENTIAL_DOMAINS,
  'external',
  ...CREDENTIAL_DOMAINS.map((name) => `device_${name}`),
];
const DEBUG_VARIANTS = ['debug', 'debugOptimized'];

function excludeAll(indent) {
  return BACKUP_DOMAINS.map((domain) => `${indent}<exclude domain="${domain}" path="." />`).join(
    '\n',
  );
}

/** Release trust: system CAs only. Cleartext stays off unless a QA build talks to local services. */
function releaseNetworkSecurityConfig({ cleartextTraffic }) {
  return `${XML_HEADER}
<network-security-config>
  <base-config cleartextTrafficPermitted="${String(cleartextTraffic)}">
    <trust-anchors>
      <certificates src="system" />
    </trust-anchors>
  </base-config>
</network-security-config>
`;
}

/** Debug builds load Metro over HTTP and may sit behind a user-installed proxy CA. */
function debugNetworkSecurityConfig() {
  return `${XML_HEADER}
<network-security-config>
  <base-config cleartextTrafficPermitted="true">
    <trust-anchors>
      <certificates src="system" />
      <certificates src="user" />
    </trust-anchors>
  </base-config>
</network-security-config>
`;
}

/** Android 12+ cloud backup and device transfer: nothing leaves the device. */
function dataExtractionRules() {
  return `${XML_HEADER}
<data-extraction-rules>
  <cloud-backup>
${excludeAll('    ')}
  </cloud-backup>
  <device-transfer>
${excludeAll('    ')}
  </device-transfer>
</data-extraction-rules>
`;
}

/** Android 11 and older full backup: nothing leaves the device. */
function backupRules() {
  return `${XML_HEADER}
<full-backup-content>
${excludeAll('  ')}
</full-backup-content>
`;
}

function applyAndroidManifest(manifest) {
  const application = manifest.manifest.application?.[0]?.$;
  if (!application) {
    throw new Error('Android application manifest entry is missing');
  }
  application['android:allowBackup'] = 'false';
  application['android:fullBackupContent'] = `@xml/${BACKUP_RULES}`;
  application['android:dataExtractionRules'] = `@xml/${DATA_EXTRACTION_RULES}`;
  application['android:networkSecurityConfig'] = `@xml/${NETWORK_SECURITY_CONFIG}`;
  return manifest;
}

/** Without the opt-in iOS keeps its default, which leaves files readable once the phone was unlocked after boot. */
function applyEntitlements(entitlements, { iosCompleteFileProtection }) {
  return iosCompleteFileProtection
    ? { ...entitlements, [IOS_DATA_PROTECTION]: IOS_COMPLETE_PROTECTION }
    : entitlements;
}

/** Reads the opt-in from the `plugins` list of the product's Expo config. */
function completeFileProtectionChosen(plugins = []) {
  return plugins.some(
    (plugin) =>
      Array.isArray(plugin) &&
      PLUGIN_PATH.test(String(plugin[0])) &&
      plugin[1]?.iosCompleteFileProtection === true,
  );
}

function androidResourceFiles({ cleartextTraffic }) {
  return {
    [`app/src/main/res/xml/${NETWORK_SECURITY_CONFIG}.xml`]: releaseNetworkSecurityConfig({
      cleartextTraffic,
    }),
    ...Object.fromEntries(
      DEBUG_VARIANTS.map((variant) => [
        `app/src/${variant}/res/xml/${NETWORK_SECURITY_CONFIG}.xml`,
        debugNetworkSecurityConfig(),
      ]),
    ),
    [`app/src/main/res/xml/${DATA_EXTRACTION_RULES}.xml`]: dataExtractionRules(),
    [`app/src/main/res/xml/${BACKUP_RULES}.xml`]: backupRules(),
  };
}

function attribute(xml, name) {
  return new RegExp(`${name}="([^"]*)"`, 'u').exec(xml)?.[1];
}

function androidProblems({ manifestXml, releaseNetworkConfig, cleartextTraffic }) {
  const problems = [];
  if (attribute(manifestXml, 'android:allowBackup') !== 'false') {
    problems.push('android:allowBackup must be "false"');
  }
  if (attribute(manifestXml, 'android:fullBackupContent') !== `@xml/${BACKUP_RULES}`) {
    problems.push('android:fullBackupContent must exclude app data from backups');
  }
  if (attribute(manifestXml, 'android:dataExtractionRules') !== `@xml/${DATA_EXTRACTION_RULES}`) {
    problems.push(
      'android:dataExtractionRules must exclude app data from cloud backup and device transfer',
    );
  }
  if (
    attribute(manifestXml, 'android:networkSecurityConfig') !== `@xml/${NETWORK_SECURITY_CONFIG}`
  ) {
    problems.push(
      'android:networkSecurityConfig must point at the release network security config',
    );
  }
  if (releaseNetworkConfig.includes('src="user"')) {
    problems.push('the release network security config must not trust user-installed CAs');
  }
  if (!releaseNetworkConfig.includes('src="system"')) {
    problems.push('the release network security config must trust system CAs');
  }
  if (
    !cleartextTraffic &&
    attribute(releaseNetworkConfig, 'cleartextTrafficPermitted') !== 'false'
  ) {
    problems.push('the release network security config must refuse cleartext traffic');
  }
  return problems;
}

function iosProblems({ entitlementsXml, iosCompleteFileProtection }) {
  if (!iosCompleteFileProtection) {
    return [];
  }
  const protection = new RegExp(
    `<key>${IOS_DATA_PROTECTION.replaceAll('.', '\\.')}</key>\\s*<string>${IOS_COMPLETE_PROTECTION}</string>`,
    'u',
  );
  return protection.test(entitlementsXml)
    ? []
    : [`${IOS_DATA_PROTECTION} must be ${IOS_COMPLETE_PROTECTION}`];
}

/**
 * Every way a prebuilt native project breaks the TR-03161 backup and transport
 * rules. Pass the raw files `expo prebuild` wrote; a missing platform is skipped.
 */
function dataProtectionProblems({ android, ios, cleartextTraffic = false }) {
  return [
    ...(android === undefined ? [] : androidProblems({ ...android, cleartextTraffic })),
    ...(ios === undefined ? [] : iosProblems(ios)),
  ];
}

function withDataProtection(
  config,
  { cleartextTraffic = false, iosCompleteFileProtection = false } = {},
) {
  const withManifest = withAndroidManifest(config, (mod) => {
    applyAndroidManifest(mod.modResults);
    return mod;
  });
  const withResources = withDangerousMod(withManifest, [
    'android',
    async (mod) => {
      const androidRoot = mod.modRequest.platformProjectRoot;
      for (const [relative, contents] of Object.entries(
        androidResourceFiles({ cleartextTraffic }),
      )) {
        const target = path.join(androidRoot, relative);
        await fs.promises.mkdir(path.dirname(target), { recursive: true });
        await fs.promises.writeFile(target, contents);
      }
      return mod;
    },
  ]);
  return withEntitlementsPlist(withResources, (mod) => {
    mod.modResults = applyEntitlements(mod.modResults, { iosCompleteFileProtection });
    return mod;
  });
}

module.exports = withDataProtection;
module.exports.applyAndroidManifest = applyAndroidManifest;
module.exports.applyEntitlements = applyEntitlements;
module.exports.completeFileProtectionChosen = completeFileProtectionChosen;
module.exports.androidResourceFiles = androidResourceFiles;
module.exports.dataProtectionProblems = dataProtectionProblems;
module.exports.NETWORK_SECURITY_CONFIG = NETWORK_SECURITY_CONFIG;
