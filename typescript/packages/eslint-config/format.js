import { lstatSync, readFileSync, writeFileSync } from 'node:fs';
import { basename, dirname, join } from 'node:path';
import { format, getFileInfo } from 'prettier';
import config from './prettier.js';
import {
  CODE_FILE,
  findPackage,
  isGenerated,
  isGeneratedOutput,
  repositoryFiles,
} from './repository.js';

/** Generated files that cannot hold an `@generated` comment. */
const GENERATED_FILES = new Set(['pnpm-lock.yaml', 'privacy-manifest.json']);

/** Every file of an app or package, and code anywhere else in the repository. */
function isCovered(root, path) {
  if (GENERATED_FILES.has(basename(path)) || !lstatSync(path).isFile()) return false;
  return CODE_FILE.test(path) || findPackage(root, dirname(path)).directory !== root;
}

async function formatted(path, source) {
  try {
    return await format(source, { ...config, filepath: path });
  } catch (error) {
    throw new Error(`prettier cannot parse ${path}: ${error.message}`, { cause: error });
  }
}

/** Files in `paths`, ignored ones left out, that differ from the shared format. `write` rewrites them. */
export async function unformatted(root, paths, { write = false } = {}) {
  const files = [];
  for (const file of repositoryFiles(root, paths)) {
    const path = join(root, file);
    if (isGeneratedOutput(file) || !isCovered(root, path)) continue;
    const { inferredParser } = await getFileInfo(path, { resolveConfig: false });
    if (inferredParser === null || isGenerated(path)) continue;
    const source = readFileSync(path, 'utf8');
    const result = await formatted(path, source);
    if (result === source) continue;
    files.push(file);
    if (write) writeFileSync(path, result);
  }
  return files;
}
