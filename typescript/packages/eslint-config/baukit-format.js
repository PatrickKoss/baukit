#!/usr/bin/env node
import { parseArgs } from 'node:util';
import { unformatted } from './format.js';
import { repositoryRoot, rootPaths } from './repository.js';

const { values, positionals } = parseArgs({
  allowPositionals: true,
  options: { write: { type: 'boolean', default: false } },
});
const root = repositoryRoot();
const files = await unformatted(root, rootPaths(root, positionals), values);

for (const file of files) console.log(file);
if (files.length > 0 && !values.write) {
  console.error(`baukit-format: ${files.length} files need formatting; run baukit-format --write`);
  process.exitCode = 1;
}
