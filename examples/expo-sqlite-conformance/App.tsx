import { useEffect, useState, type ReactElement } from 'react';
import { StyleSheet, Text, View } from 'react-native';

import { runConformance } from './src/conformance';
import { saveResult } from './src/result';

const PASS_MARKER = 'BAUKIT_SQLITE_CONFORMANCE_PASS';
const FAIL_MARKER = 'BAUKIT_SQLITE_CONFORMANCE_FAIL';

export default function App(): ReactElement {
  const [status, setStatus] = useState('Running real Expo SQLite conformance…');

  useEffect(() => {
    let mounted = true;
    void runConformance()
      .then((result) => {
        const message = `${PASS_MARKER} ${JSON.stringify(result)}`;
        saveResult(message);
        if (mounted) setStatus(message);
      })
      .catch((cause: unknown) => {
        const detail = cause instanceof Error ? cause.message : String(cause);
        const message = `${FAIL_MARKER} ${detail}`;
        saveResult(message);
        if (mounted) setStatus(message);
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
