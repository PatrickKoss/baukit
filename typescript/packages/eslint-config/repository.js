import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { dirname, join, relative, resolve } from 'node:path';

export const CODE_FILE = /\.[cm]?[jt]sx?$/;

/** Build output and generated code. Lint ignores them and `baukit-format` skips them. */
export const GENERATED_DIRECTORIES = [
  'dist',
  'coverage',
  'generated',
  '.expo',
  '.turbo',
  '.stryker-tmp',
  'playwright-report',
  'blob-report',
  'test-results',
];

/** `file`, relative to the repository root, sits in one of the generated directories. */
export function isGeneratedOutput(file) {
  return file
    .split('/')
    .slice(0, -1)
    .some((segment) => GENERATED_DIRECTORIES.includes(segment));
}
const GENERATED_MARKER = /@generated\b/;
const MARKER_LINES = 5;

export function repositoryRoot() {
  return execFileSync('git', ['rev-parse', '--show-toplevel'], { encoding: 'utf8' }).trim();
}

/** Command line `paths` relative to `root`, read from the working directory; none means all of `root`. */
export function rootPaths(root, paths) {
  if (paths.length === 0) return ['.'];
  return paths.map((path) => relative(root, resolve(path)) || '.');
}

/** The files in `paths` that Git tracks or would add. A path that names none of them is an error. */
export function repositoryFiles(root, paths) {
  const options = { cwd: root, encoding: 'utf8', maxBuffer: Infinity };
  const selection = ['--cached', '--others', '--exclude-standard', '--error-unmatch'];
  return execFileSync('git', ['ls-files', '-z', ...selection, '--', ...paths], options)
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
