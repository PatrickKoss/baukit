import { readdirSync, readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { join } from 'node:path';

import { QA_BUILD_FLAG } from './qa-build-flag.mjs';

const require = createRequire(import.meta.url);
const { getConfig } = require('expo/config');
const {
  NETWORK_SECURITY_CONFIG,
  completeFileProtectionChosen,
  dataProtectionProblems,
} = require('../plugins/with-data-protection.cjs');
const PLATFORMS = new Set(['android', 'ios']);

function androidFiles(root) {
  const main = join(root, 'android', 'app', 'src', 'main');
  return {
    manifestXml: readFileSync(join(main, 'AndroidManifest.xml'), 'utf8'),
    releaseNetworkConfig: readFileSync(
      join(main, 'res', 'xml', `${NETWORK_SECURITY_CONFIG}.xml`),
      'utf8',
    ),
  };
}

function iosFiles(root) {
  const iosRoot = join(root, 'ios');
  const entitlements = readdirSync(iosRoot, { withFileTypes: true })
    .filter((entry) => entry.isDirectory() && entry.name !== 'Pods')
    .flatMap((directory) =>
      readdirSync(join(iosRoot, directory.name))
        .filter((name) => name.endsWith('.entitlements'))
        .map((name) => join(iosRoot, directory.name, name)),
    );
  const { exp } = getConfig(root, { skipSDKVersionRequirement: true });
  return {
    entitlementsXml: entitlements.map((file) => readFileSync(file, 'utf8')).join('\n'),
    iosCompleteFileProtection: completeFileProtectionChosen(exp.plugins),
  };
}

/** Reads the prebuilt project for `platform` under `root` and lists its data-protection problems. */
export function prebuiltProblems(root, platform, environment) {
  if (!PLATFORMS.has(platform)) {
    throw new Error(`platform must be android or ios, not ${platform}`);
  }
  const cleartextTraffic = environment[QA_BUILD_FLAG] === '1';
  return dataProtectionProblems(
    platform === 'android'
      ? { android: androidFiles(root), cleartextTraffic }
      : { ios: iosFiles(root), cleartextTraffic },
  );
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const [platform = ''] = process.argv.slice(2);
  const problems = prebuiltProblems(process.cwd(), platform, process.env);
  for (const problem of problems) {
    console.error(`data protection: ${problem}`);
  }
  process.exitCode = problems.length === 0 ? 0 : 1;
}
