import { readdirSync, readFileSync } from 'node:fs';
import { join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

import { isRecord } from '@baukit/type-guards';
import { describe, expect, it } from 'vitest';

import { type PackageSources, productionImports } from './test-support/production-imports.js';

const packagesDir = fileURLToPath(new URL('../../', import.meta.url));
const SOURCE = /\.(?:[cm]?[jt]sx?)$/;

function sourceFiles(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const path = join(dir, entry.name);
    if (entry.isDirectory())
      return ['node_modules', 'dist'].includes(entry.name) ? [] : sourceFiles(path);
    return SOURCE.test(entry.name) ? [path] : [];
  });
}

function workspacePackages(): PackageSources[] {
  return readdirSync(packagesDir, { withFileTypes: true })
    .filter((entry) => entry.isDirectory() && entry.name !== 'trace-validation')
    .map((entry) => {
      const directory = join(packagesDir, entry.name);
      const manifest: unknown = JSON.parse(readFileSync(join(directory, 'package.json'), 'utf8'));
      return {
        directory: relative(packagesDir, directory),
        manifest: isRecord(manifest) ? manifest : {},
        files: sourceFiles(directory).map((path) => ({
          path: relative(packagesDir, path),
          text: readFileSync(path, 'utf8'),
        })),
      };
    });
}

const source = (
  files: Record<string, string>,
  manifest: Record<string, unknown> = {},
): PackageSources => ({
  directory: 'pkg',
  manifest,
  files: Object.entries(files).map(([path, text]) => ({ path, text })),
});

describe('productionImports', () => {
  it('accepts a dev dependency used from test files', () => {
    expect(
      productionImports([
        source(
          { 'pkg/src/a.test.ts': "import { encodeLine } from '@baukit/trace-validation';" },
          { devDependencies: { '@baukit/trace-validation': '^0.37.0' } },
        ),
      ]),
    ).toEqual([]);
  });

  it.each(['dependencies', 'peerDependencies', 'optionalDependencies'])(
    'reports the package in %s',
    (field) => {
      expect(
        productionImports([source({}, { [field]: { '@baukit/trace-validation': '^0.37.0' } })]),
      ).toEqual([`pkg/package.json lists @baukit/trace-validation in ${field}`]);
    },
  );

  it.each([
    "import { encodeLine } from '@baukit/trace-validation';",
    'export * from "@baukit/trace-validation";',
    "const trace = await import('@baukit/trace-validation');",
    "const trace = require('@baukit/trace-validation');",
    "import type { TraceSink } from '@baukit/trace-validation/sink';",
  ])('reports a non-test import: %s', (text) => {
    expect(productionImports([source({ 'pkg/src/vitest.ts': text })])).toEqual([
      'pkg/src/vitest.ts imports @baukit/trace-validation outside a *.test.ts file',
    ]);
  });

  it('keeps every workspace package free of production imports', () => {
    expect(productionImports(workspacePackages())).toEqual([]);
  });
});
