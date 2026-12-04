import { globSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

import privacyManifest from '../privacy-manifest.json';

const MOBILE_ROOT = join(__dirname, '..');

/** Every `category reason` pair an Apple privacy manifest declares. */
function declaredReasons(plist: string): string[] {
  return plist.split('<dict>').flatMap((entry) => {
    const category = /<key>NSPrivacyAccessedAPIType<\/key>\s*<string>([^<]+)/u.exec(entry)?.[1];
    const reasons = /<key>NSPrivacyAccessedAPITypeReasons<\/key>\s*<array>([^]*?)<\/array>/u.exec(
      entry,
    )?.[1];
    if (category === undefined || reasons === undefined) return [];
    return [...reasons.matchAll(/<string>([^<]+)/gu)].map(
      (match) => `${category} ${match[1] ?? ''}`,
    );
  });
}

function sdkManifests(): string[] {
  return globSync('node_modules/.pnpm/*/node_modules/{*,@*/*}/**/PrivacyInfo.xcprivacy', {
    cwd: MOBILE_ROOT,
    exclude: (path) => path.endsWith('/template') || path.endsWith('/templates'),
  });
}

it('declares every required-reason API the installed SDKs declare', () => {
  const manifests = sdkManifests();
  expect(manifests.some((path) => path.includes('/react-native/'))).toBe(true);
  const sdkReasons = new Set(
    manifests.flatMap((path) => declaredReasons(readFileSync(join(MOBILE_ROOT, path), 'utf8'))),
  );
  const appReasons: readonly string[] = privacyManifest.NSPrivacyAccessedAPITypes.flatMap((api) =>
    api.NSPrivacyAccessedAPITypeReasons.map(
      (reason) => `${api.NSPrivacyAccessedAPIType} ${reason}`,
    ),
  );
  expect([...sdkReasons].filter((reason) => !appReasons.includes(reason))).toEqual([]);
});

it('reads categories and reasons in either key order', () => {
  const type = '<key>NSPrivacyAccessedAPIType</key><string>Disk</string>';
  const reasons =
    '<key>NSPrivacyAccessedAPITypeReasons</key><array><string>A.1</string><string>B.1</string></array>';
  for (const entry of [type + reasons, reasons + type]) {
    expect(declaredReasons(`<dict><array><dict>${entry}</dict></array></dict>`)).toEqual([
      'Disk A.1',
      'Disk B.1',
    ]);
  }
});
