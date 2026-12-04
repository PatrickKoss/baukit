import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';

export const CODE_FILE = /\.[cm]?[jt]sx?$/;
const GENERATED_MARKER = /@generated\b/;
const MARKER_LINES = 5;

export function repositoryRoot() {
  return execFileSync('git', ['rev-parse', '--show-toplevel'], { encoding: 'utf8' }).trim();
}

export function trackedFiles(root, paths) {
  const options = { cwd: root, encoding: 'utf8', maxBuffer: Infinity };
  return execFileSync('git', ['ls-files', '-z', '--error-unmatch', '--', ...paths], options)
    .split('\0')
    .filter((file) => file !== '' && existsSync(join(root, file)));
}

export function isGenerated(path) {
  const head = readFileSync(path, 'utf8').split('\n', MARKER_LINES).join('\n');
  return GENERATED_MARKER.test(head);
}

export function readJson(path) {
  return existsSync(path) ? JSON.parse(readFileSync(path, 'utf8')) : undefined;
}

/** The nearest package of a file. A manifest without scripts only sets the module type. */
export function findPackage(root, directory) {
  const manifest = readJson(join(directory, 'package.json'));
  if (manifest?.scripts !== undefined) return { directory, manifest };
  return directory === root
    ? { directory, manifest: undefined }
    : findPackage(root, dirname(directory));
}
