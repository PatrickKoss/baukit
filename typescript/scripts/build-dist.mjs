// Compiles the package in the working directory and deletes every file in `dist` that the
// compiler did not write. Pass the tsconfig files. Run steps that add other files afterwards.
import { spawnSync } from 'node:child_process';
import { existsSync, readdirSync, rmSync } from 'node:fs';
import { createRequire } from 'node:module';
import { join, resolve } from 'node:path';

const EMITTED = 'TSFILE: ';
const MAX_OUTPUT_BYTES = 64 * 1024 * 1024;
const dist = resolve('dist');
const tsc = createRequire(resolve('package.json')).resolve('typescript/bin/tsc');

function compile(project) {
  const { status, stdout, error } = spawnSync(
    process.execPath,
    [tsc, '-p', project, '--listEmittedFiles'],
    { encoding: 'utf8', maxBuffer: MAX_OUTPUT_BYTES, stdio: ['ignore', 'pipe', 'inherit'] },
  );
  if (error !== undefined) throw error;
  const lines = stdout.split(/\r?\n/).filter((line) => line !== '');
  for (const line of lines) if (!line.startsWith(EMITTED)) console.log(line);
  if (status !== 0) process.exit(status ?? 1);
  return lines
    .filter((line) => line.startsWith(EMITTED))
    .map((line) => resolve(line.slice(EMITTED.length)));
}

const emitted = new Set(process.argv.slice(2).flatMap(compile));
if (emitted.size === 0) throw new Error('The compiler wrote no files. Pass a tsconfig file.');

const entries = existsSync(dist) ? readdirSync(dist, { recursive: true, withFileTypes: true }) : [];
for (const entry of entries) {
  const path = join(entry.parentPath, entry.name);
  if (!entry.isDirectory() && !emitted.has(path)) rmSync(path);
}
