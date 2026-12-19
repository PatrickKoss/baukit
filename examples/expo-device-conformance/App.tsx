import { useEffect, useState, type ReactElement } from 'react';
import { StyleSheet, Text, View } from 'react-native';

import { isPermissionGranted, runDenied, runGranted } from './src/notifications';
import { saveResult } from './src/result';
import { runConformance as runSqliteConformance } from './src/sqlite/conformance';
import { runVectors, type SuiteResult } from './src/vectors';

const VECTORS_PASS_MARKER = 'BAUKIT_HERMES_VECTORS_PASS';
const SQLITE_PASS_MARKER = 'BAUKIT_SQLITE_CONFORMANCE_PASS';
const GRANTED_PASS_MARKER = 'BAUKIT_NOTIFICATIONS_GRANTED_PASS';
const DENIED_PASS_MARKER = 'BAUKIT_NOTIFICATIONS_DENIED_PASS';
const PERMISSION_MARKER = 'BAUKIT_NOTIFICATIONS_PERMISSION';
const MISMATCH_MARKER = 'BAUKIT_HERMES_VECTOR_MISMATCH';
const FAIL_MARKER = 'BAUKIT_DEVICE_CONFORMANCE_FAIL';

declare const HermesInternal: unknown;

function reportMismatches(suite: string, result: SuiteResult, lines: string[]): void {
  for (const found of result.mismatches) {
    lines.push(`${MISMATCH_MARKER} ${suite} ${JSON.stringify(found)}`);
  }
}

async function runConformance(lines: string[]): Promise<void> {
  if (typeof HermesInternal === 'undefined') {
    throw new Error('the JavaScript engine is not Hermes');
  }
  const vectors = runVectors();
  reportMismatches('zonedTime', vectors.zonedTime, lines);
  reportMismatches('notificationPlan', vectors.notificationPlan, lines);
  const mismatches =
    vectors.zonedTime.mismatches.length + vectors.notificationPlan.mismatches.length;
  if (mismatches > 0) {
    throw new Error(`${String(mismatches)} vector(s) disagree with the fixtures inside Hermes`);
  }
  const deviceZone = Intl.DateTimeFormat().resolvedOptions().timeZone;
  lines.push(
    `${VECTORS_PASS_MARKER} ${JSON.stringify({
      zonedTime: vectors.zonedTime.passed,
      notificationPlan: vectors.notificationPlan.passed,
      deviceZone,
    })}`,
  );
  saveResult(lines.join('\n'));

  const granted = await isPermissionGranted((status) => {
    lines.push(`${PERMISSION_MARKER} ${status}`);
    saveResult(lines.join('\n'));
  });
  if (granted) {
    const sqlite = await runSqliteConformance();
    lines.push(`${SQLITE_PASS_MARKER} ${JSON.stringify(sqlite)}`);
    saveResult(lines.join('\n'));
    lines.push(`${GRANTED_PASS_MARKER} ${JSON.stringify(await runGranted())}`);
  } else {
    lines.push(`${DENIED_PASS_MARKER} ${JSON.stringify(await runDenied())}`);
  }
}

export default function App(): ReactElement {
  const [status, setStatus] = useState(
    'Running SQLite, Hermes vectors, and expo-notifications device conformance…',
  );

  useEffect(() => {
    let mounted = true;
    const lines: string[] = [];
    void runConformance(lines)
      .then(() => {
        const result = lines.join('\n');
        saveResult(result);
        if (mounted) setStatus(result);
      })
      .catch((cause: unknown) => {
        const detail = cause instanceof Error ? cause.message : String(cause);
        const result = [...lines, `${FAIL_MARKER} ${detail}`].join('\n');
        saveResult(result);
        if (mounted) setStatus(result);
      });
    return () => {
      mounted = false;
    };
  }, []);

  return (
    <View style={styles.container}>
      <Text selectable>{status}</Text>
    </View>
  );
}

const styles = StyleSheet.create({
  container: {
    flex: 1,
    justifyContent: 'center',
    padding: 24,
  },
});
