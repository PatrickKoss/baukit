import { readdirSync, readFileSync } from 'node:fs';

/** Packages that only a browser or Node loads. Every other package can end up in a mobile app. */
const NOT_ON_A_DEVICE = [
  'analytics-posthog-web',
  'auth-node',
  'auth-web',
  'csp',
  'data-contracts-dexie',
  'eslint-config',
  'pwa-web',
  'trace-validation',
];

/** The packages that a mobile app can load. Throws when one of them needs a package that stays out. */
export function devicePackages(packagesDir) {
  const all = readdirSync(packagesDir);
  const unknown = NOT_ON_A_DEVICE.filter((name) => !all.includes(name));
  if (unknown.length > 0) throw new Error(`No such package: ${unknown.join(', ')}`);
  const onDevice = all.filter((name) => !NOT_ON_A_DEVICE.includes(name));
  for (const name of onDevice) {
    const manifest = readFileSync(new URL(`${name}/package.json`, packagesDir), 'utf8');
    const { dependencies = {}, peerDependencies = {} } = JSON.parse(manifest);
    const missed = NOT_ON_A_DEVICE.filter(
      (other) => `@baukit/${other}` in { ...dependencies, ...peerDependencies },
    );
    if (missed.length > 0) {
      throw new Error(
        `${name} can run on a device and loads ${missed.join(', ')}, which stays out`,
      );
    }
  }
  return onDevice;
}
