#!/usr/bin/env node
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';

/**
 * Gives a generated mobile app two pages whose address holds a code, as docs/guide/navigation.md
 * describes them. The invitation is lost with a sign-in, and the ticket opens again after it. The
 * generated app has no such page of its own.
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

const TICKET_PATTERN = '/ticket/[code]';
const TICKET_PAGE = `import { useState, type ReactElement } from 'react';
import { Pressable, Text } from 'react-native';
import { useLocalSearchParams } from 'expo-router';
import { useHeldParams } from '@baukit/navigation';

export default function TicketScreen(): ReactElement {
  const { code: own } = useLocalSearchParams<{ code?: string }>();
  const held = useHeldParams('${TICKET_PATTERN}');
  const [isRedeemed, setRedeemed] = useState(false);
  const code = own ?? held?.['code'];
  if (code === undefined) return <Text>Open the link again</Text>;
  const redeem = async (): Promise<void> => {
    const { ok } = await fetch('/tickets/redeem', { method: 'POST', body: code });
    setRedeemed(ok);
  };
  return (
    <>
      <Text>{\`Ticket \${code}\`}</Text>
      <Pressable accessibilityRole="button" onPress={() => void redeem()}>
        <Text>Redeem ticket</Text>
      </Pressable>
      {isRedeemed ? <Text>Ticket redeemed</Text> : null}
    </>
  );
}
`;

function replaceOnce(text, part, replacement) {
  if (text.split(part).length !== 2) throw new Error(`routes.ts has not exactly one "${part}"`);
  return text.replace(part, () => replacement);
}

const routesFile = join(directory, 'src/routes.ts');
let routes = await readFile(routesFile, 'utf8');
routes = replaceOnce(
  routes,
  "  '/delete-profile',\n",
  `  '/delete-profile',\n  '${PATTERN}',\n  '/ticket',\n  '${TICKET_PATTERN}',\n`,
);
routes = replaceOnce(
  routes,
  'const ROUTE_STORAGE: RouteStorage<(typeof LINKABLE_ROUTES)[number]> = {};',
  `const ROUTE_STORAGE: RouteStorage<(typeof LINKABLE_ROUTES)[number]> = {
  '${PATTERN}': 'memory',
  '${TICKET_PATTERN}': { memory: true, opensAt: '/ticket' },
};`,
);
await writeFile(routesFile, routes);
await mkdir(join(directory, 'app/(tabs)/invite'));
await writeFile(join(directory, `app/(tabs)${PATTERN}.tsx`), PAGE);
await mkdir(join(directory, 'app/(tabs)/ticket'));
await writeFile(join(directory, 'app/(tabs)/ticket/index.tsx'), TICKET_PAGE);
await writeFile(join(directory, `app/(tabs)${TICKET_PATTERN}.tsx`), TICKET_PAGE);
