#!/usr/bin/env node
import { copyFile, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';

/**
 * Gives a generated web app with sign-in a page whose address holds a one-time code, as
 * docs/guide/navigation.md describes it, and a browser spec that signs in from there. The generated
 * app has no such page of its own. Build the app after it, then run scripts/web-session-stack.py.
 *
 * Usage: add.mjs WEB_DIR
 */
const [directory] = process.argv.slice(2);
if (directory === undefined) {
  console.error('usage: add.mjs WEB_DIR');
  process.exit(64);
}

async function replaceOnce(file, part, replacement) {
  const path = join(directory, file);
  const text = await readFile(path, 'utf8');
  if (text.split(part).length !== 2) throw new Error(`${file} has not exactly one "${part}"`);
  await writeFile(
    path,
    text.replace(part, () => replacement),
  );
}

const source = (name) => join(import.meta.dirname, name);

await replaceOnce(
  'src/routes.ts',
  'const SIGN_IN_SECRETS = {} as const',
  "const SIGN_IN_SECRETS = { '/': ['invite'] } as const",
);
await replaceOnce(
  'src/App.tsx',
  "import { useItemsViewedEvent, useLocationSearch } from './app-hooks';",
  "import { useItemsViewedEvent, useLocationSearch } from './app-hooks';\n" +
    "import { InvitationPanel } from './invitation-panel';",
);
await replaceOnce(
  'src/App.tsx',
  '      <IdentityPanel session={session} />\n      <ItemsPanel',
  '      <IdentityPanel session={session} />\n' +
    "      {session.authenticated ? <InvitationPanel own={searchParams.get('invite')} /> : null}\n" +
    '      <ItemsPanel',
);
await copyFile(source('invitation-panel.tsx'), join(directory, 'src/invitation-panel.tsx'));
await copyFile(source('held-page.spec.ts'), join(directory, 'e2e/stack/held-page.spec.ts'));
