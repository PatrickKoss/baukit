#!/usr/bin/env node
import { createHash } from 'node:crypto';
import { mkdir, readdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';

const WORKER_FILE = 'baukit-pwa-worker.js';
const PRODUCT_WORKER_FILE = 'sw.js';
const BUILD_LINE_START = 'globalThis.BaukitPwaBuild = ';
const HASHED_FILE = /^(?:assets|_expo\/static)\/.+\.(?:css|m?js)$/u;

function pwaEnabled(manifest) {
  let inCapabilities = false;
  for (const line of manifest.split('\n')) {
    const value = line.trim();
    if (value.startsWith('[') && value.endsWith(']')) {
      inCapabilities = value === '[capabilities]';
      continue;
    }
    if (inCapabilities && /^pwa\s*=\s*true(?:\s+#.*)?$/.test(value)) {
      return true;
    }
  }
  return false;
}

async function readIfPresent(path) {
  try {
    return await readFile(path);
  } catch (error) {
    if (error instanceof Error && 'code' in error && error.code === 'ENOENT') {
      return null;
    }
    throw error;
  }
}

async function buildLine(siteDirectory, startPage) {
  const entries = await readdir(siteDirectory, { recursive: true });
  const files = entries
    .map((entry) => entry.replaceAll('\\', '/'))
    .filter((entry) => HASHED_FILE.test(entry))
    .sort()
    .map((entry) => `/${entry}`);
  const hash = createHash('sha256').update(JSON.stringify(files)).update(startPage).digest('hex');
  return `${BUILD_LINE_START}${JSON.stringify({ id: hash.slice(0, 16), files })};\n`;
}

/**
 * Writes the scripts and stylesheets of a finished build into the first line of its `sw.js`. It reads
 * only the build, because the image build has no `baukit.toml`.
 */
export async function listBuildFiles({ webDirectory, outputDirectory, check }) {
  const siteDirectory = join(webDirectory, outputDirectory);
  if ((await readIfPresent(join(siteDirectory, WORKER_FILE))) === null) {
    return `${outputDirectory} has no ${WORKER_FILE}; no build files are listed.`;
  }
  const workerPath = join(siteDirectory, PRODUCT_WORKER_FILE);
  const worker = await readIfPresent(workerPath);
  if (worker === null) {
    return `${outputDirectory} has no ${PRODUCT_WORKER_FILE}; no build files are listed.`;
  }
  const startPage = await readFile(join(siteDirectory, 'index.html'));
  const source = worker.toString('utf8');
  const withoutList = source.startsWith(BUILD_LINE_START)
    ? source.slice(source.indexOf('\n') + 1)
    : source;
  const expected = (await buildLine(siteDirectory, startPage)) + withoutList;
  if (check) {
    if (source !== expected) {
      throw new Error(
        `${join(outputDirectory, PRODUCT_WORKER_FILE)} lists the files of another build. Run: corepack pnpm run build:sw`,
      );
    }
    return `${join(outputDirectory, PRODUCT_WORKER_FILE)} lists the files of this build.`;
  }
  await writeFile(workerPath, expected);
  return `Listed the files of this build in ${join(outputDirectory, PRODUCT_WORKER_FILE)}.`;
}

export async function buildWorker({
  webDirectory,
  outputDirectory = 'public',
  check,
  resolveWorker = () => import.meta.resolve('@baukit/pwa-web/worker'),
}) {
  const manifestPath = resolve(webDirectory, '..', 'baukit.toml');
  const output = join(outputDirectory, WORKER_FILE);
  const outputPath = join(webDirectory, output);
  const manifest = await readFile(manifestPath, 'utf8');

  if (!pwaEnabled(manifest)) {
    const existing = await readIfPresent(outputPath);
    if (existing !== null) {
      throw new Error(`${output} exists while capabilities.pwa is false`);
    }
    return 'PWA capability is disabled; no worker artifact is expected.';
  }

  if (
    outputDirectory !== 'public' &&
    (await readIfPresent(join(webDirectory, outputDirectory, 'index.html'))) === null
  ) {
    throw new Error('Web export is missing. Run: corepack pnpm exec expo export --platform web');
  }

  const resolvedWorker = resolveWorker();
  const workerPath = resolvedWorker.startsWith('file:')
    ? fileURLToPath(resolvedWorker)
    : resolvedWorker;
  const expected = await readFile(workerPath);

  if (check) {
    const actual = await readIfPresent(outputPath);
    if (actual === null || !actual.equals(expected)) {
      throw new Error(`Worker artifact is stale. Run: corepack pnpm run build:sw`);
    }
    return `Worker artifact is current at ${output}.`;
  }

  await mkdir(dirname(outputPath), { recursive: true });
  await writeFile(outputPath, expected);
  return `Copied @baukit/pwa-web/worker to ${output}.`;
}

const invokedPath =
  process.argv[1] === undefined ? null : pathToFileURL(resolve(process.argv[1])).href;
if (invokedPath === import.meta.url) {
  const webDirectory = dirname(dirname(fileURLToPath(import.meta.url)));
  try {
    const { values } = parseArgs({
      options: {
        check: { type: 'boolean', default: false },
        'output-dir': { type: 'string', default: 'public' },
        'list-files': { type: 'string' },
      },
    });
    const { check, 'output-dir': outputDirectory, 'list-files': builtDirectory } = values;
    if (builtDirectory === undefined) {
      console.log(await buildWorker({ webDirectory, outputDirectory, check }));
    }
    const siteDirectory = builtDirectory ?? outputDirectory;
    if (siteDirectory !== 'public') {
      console.log(await listBuildFiles({ webDirectory, outputDirectory: siteDirectory, check }));
    }
  } catch (error) {
    console.error(error instanceof Error ? error.message : error);
    process.exitCode = 1;
  }
}
