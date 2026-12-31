#!/usr/bin/env node
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';

/**
 * Gives a generated mobile app a page with switch rows, in both reading directions. The generated
 * app has no setting that is only on or off. tap-areas.mjs measures the page.
 *
 * Usage: add-switch-page.mjs MOBILE_DIR
 */
const [directory] = process.argv.slice(2);
if (directory === undefined) {
  console.error('usage: add-switch-page.mjs MOBILE_DIR');
  process.exit(64);
}
const ANCHOR = "  '/delete-profile',\n";
const PAGE = `import { useMemo, useState, type ReactElement } from 'react';
import { ScrollView, StyleSheet, Text, View } from 'react-native';
import { SwitchRow } from '@baukit/a11y-core/native';
import { deriveSwitchColors } from '@baukit/ui-tokens';

import { useTheme } from '../../src/theme';

const LONG_LABEL = 'Send me a summary of everything that changed since my last visit';

export default function SwitchesScreen(): ReactElement {
  const { theme } = useTheme();
  const { background, accentControl, muted, onAccent, text } = theme.color;
  const colors = useMemo(
    () =>
      deriveSwitchColors({ card: background, on: accentControl, off: muted, knob: onAccent }),
    [accentControl, background, muted, onAccent],
  );
  const [summary, setSummary] = useState(false);
  const [reminder, setReminder] = useState(true);
  const labelStyle = { color: text };
  return (
    <ScrollView>
      <Text accessibilityRole="header" style={labelStyle}>
        Switches
      </Text>
      <SwitchRow
        colors={colors}
        label="Summary"
        labelStyle={labelStyle}
        onChange={setSummary}
        value={summary}
      />
      <SwitchRow
        colors={colors}
        hint="A phone shows it on the lock screen"
        hintStyle={labelStyle}
        label={LONG_LABEL}
        labelStyle={labelStyle}
        onChange={setReminder}
        value={reminder}
      />
      <View style={styles.rightToLeft}>
        <SwitchRow
          colors={colors}
          label="תזכורת שבועית"
          labelStyle={labelStyle}
          onChange={setReminder}
          value={reminder}
        />
      </View>
    </ScrollView>
  );
}

const styles = StyleSheet.create({ rightToLeft: { direction: 'rtl' } });
`;

const routesFile = join(directory, 'src/routes.ts');
const routes = await readFile(routesFile, 'utf8');
if (routes.split(ANCHOR).length !== 2) {
  throw new Error('routes.ts has not exactly one entry for /delete-profile');
}
await writeFile(
  routesFile,
  routes.replace(ANCHOR, () => `${ANCHOR}  '/switches',\n`),
);
await writeFile(join(directory, 'app/(tabs)/switches.tsx'), PAGE);
