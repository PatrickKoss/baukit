#!/usr/bin/env node
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';

/**
 * Gives a generated mobile app a page whose address holds a code, as docs/guide/navigation.md
 * describes it. The generated app has no such page of its own.
 *
 * Usage: add-invite-page.mjs MOBILE_DIR
 */
const [directory] = process.argv.slice(2);
if (directory === undefined) {
  console.error('usage: add-invite-page.mjs MOBILE_DIR');
  process.exit(64);
}
const PATTERN = '/invite/[code]';
const PAGE = `import type { ReactElement } from 'react';
import { Text } from 'react-native';
import { useLocalSearchParams } from 'expo-router';

export default function InviteScreen(): ReactElement {
  const { code } = useLocalSearchParams<{ code: string }>();
  return <Text>Invitation {code}</Text>;
}
`;

function replaceOnce(text, part, replacement) {
  if (text.split(part).length !== 2) throw new Error(`routes.ts has not exactly one "${part}"`);
  return text.replace(part, () => replacement);
}

const routesFile = join(directory, 'src/routes.ts');
let routes = await readFile(routesFile, 'utf8');
routes = replaceOnce(routes, "  '/delete-profile',\n", `  '/delete-profile',\n  '${PATTERN}',\n`);
routes = replaceOnce(
  routes,
  'const ROUTE_STORAGE: RouteStorage<(typeof LINKABLE_ROUTES)[number]> = {};',
  `const ROUTE_STORAGE: RouteStorage<(typeof LINKABLE_ROUTES)[number]> = { '${PATTERN}': 'memory' };`,
);
await writeFile(routesFile, routes);
await mkdir(join(directory, 'app/(tabs)/invite'));
await writeFile(join(directory, `app/(tabs)${PATTERN}.tsx`), PAGE);
