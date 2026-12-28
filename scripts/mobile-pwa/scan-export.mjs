#!/usr/bin/env node
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

/**
 * Runs the scan of the product's own `check:bundle` over a web export that exists already, so the
 * export runs once. The export needs its source maps.
 *
 * Usage: scan-export.mjs MOBILE_DIR
 */
const [directory] = process.argv.slice(2);
if (directory === undefined) {
  console.error('usage: scan-export.mjs MOBILE_DIR');
  process.exit(64);
}
const script = pathToFileURL(resolve(directory, 'scripts/check-production-bundle.mjs')).href;
const { publicFiles, scanExport } = await import(script);
const copied = await publicFiles(join(directory, 'public'));
const findings = await scanExport(join(directory, 'dist'), copied);
if (findings.length > 0) {
  console.error(
    `The web export carries local sign-in code or a secret key:\n${findings.join('\n')}`,
  );
  process.exitCode = 1;
}
