import { readdirSync } from 'node:fs';
import { resolve } from 'node:path';
import process from 'node:process';
import { configDefaults, defineConfig, type TestProjectInlineConfiguration } from 'vitest/config';

import { gateReports } from './vitest.gate-reports.js';

const UNIT_INCLUDE = ['src/**/*.test.{ts,tsx}'];
const UNIT_EXCLUDE = [
  ...configDefaults.exclude,
  'src/**/*.browser.test.{ts,tsx}',
  'src/**/*.native.test.tsx',
];
const NAVIGATION_DOM_TESTS = [
  'src/web.test.tsx',
  'src/scroll-history.test.ts',
  'src/expo-page-of-one-record.test.tsx',
  'src/held-params.test.tsx',
];

const workspaceRoot = resolve(import.meta.dirname);
const isWorkspaceRun = resolve(process.cwd()) === workspaceRoot;

function workspaceProjects(): TestProjectInlineConfiguration[] {
  const packagesDir = resolve(workspaceRoot, 'packages');
  const names = readdirSync(packagesDir, { withFileTypes: true })
    .filter((entry) => entry.isDirectory() && entry.name !== 'eslint-config')
    .map((entry) => entry.name)
    .sort((left, right) => left.localeCompare(right));

  return names.flatMap((name): TestProjectInlineConfiguration[] => {
    const root = resolve(packagesDir, name);
    if (name === 'navigation') {
      return [
        {
          test: {
            name: '@baukit/navigation',
            root,
            environment: 'node',
            include: ['src/**/*.test.ts'],
            exclude: [...UNIT_EXCLUDE, ...NAVIGATION_DOM_TESTS],
          },
        },
        {
          test: {
            name: '@baukit/navigation-dom',
            root,
            environment: 'jsdom',
            include: NAVIGATION_DOM_TESTS,
            exclude: UNIT_EXCLUDE,
          },
        },
      ];
    }
    return [
      {
        test: {
          name: `@baukit/${name}`,
          root,
          environment: 'node',
          include: UNIT_INCLUDE,
          exclude: UNIT_EXCLUDE,
        },
      },
    ];
  });
}

export default defineConfig({
  test: isWorkspaceRun
    ? {
        projects: workspaceProjects(),
        ...gateReports('unit'),
      }
    : {
        include: UNIT_INCLUDE,
        exclude: UNIT_EXCLUDE,
        ...gateReports('unit'),
      },
});
