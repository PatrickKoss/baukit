import { useAsyncAction, useAsyncData } from '@baukit/async/react';
import { useNetworkState } from 'expo-network';
import { useEffect, useState, type ReactElement } from 'react';
import {
  ActivityIndicator,
  Animated,
  BackHandler,
  Linking,
  LogBox,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  TextInput,
} from 'react-native';

import { CHECKS, finishCheck, type Check, type CheckResult } from './checks';
import { connectTestServer } from './server';
import { starts } from './starts';

LogBox.ignoreAllLogs();

const testServer = connectTestServer(fetch);

function runCheck(check: Check, progress: Animated.Value): Promise<CheckResult> {
  return finishCheck(check, progress, testServer);
}

async function getFirstLink(): Promise<string | null> {
  return Linking.getInitialURL();
}

function useLastLink(): string | null {
  const [link, setLink] = useState<string | null>(null);
  useEffect(() => {
    const subscription = Linking.addEventListener('url', ({ url }) => {
      setLink(url);
    });
    return () => {
      subscription.remove();
    };
  }, []);
  const first = useAsyncData(getFirstLink);
  return link ?? first.latest ?? null;
}

function Button({
  id,
  onPress,
}: {
  readonly id: string;
  readonly onPress: () => void;
}): ReactElement {
  return (
    <Pressable accessibilityRole="button" onPress={onPress} style={styles.button} testID={id}>
      <Text>{id}</Text>
    </Pressable>
  );
}

function Details({ onBack }: { readonly onBack: () => void }): ReactElement {
  useEffect(() => {
    const subscription = BackHandler.addEventListener('hardwareBackPress', () => {
      onBack();
      return true;
    });
    return () => {
      subscription.remove();
    };
  }, [onBack]);
  return <Text style={styles.page}>details page</Text>;
}

function Home({
  link,
  onDetails,
}: {
  readonly link: string | null;
  readonly onDetails: () => void;
}): ReactElement {
  const [typed, setTyped] = useState('');
  const { isConnected } = useNetworkState();
  const { run, state } = useAsyncAction(runCheck);
  const [progress] = useState(() => new Animated.Value(0));
  const result = state.status === 'done' ? state.value : undefined;

  return (
    <ScrollView contentContainerStyle={styles.page} keyboardShouldPersistTaps="handled">
      <Text>{`starts: ${String(starts)}`}</Text>
      <Text>{`link: ${link ?? 'none'}`}</Text>
      <Text>{`network: ${isConnected === true ? 'connected' : 'offline'}`}</Text>
      <TextInput
        accessibilityLabel="field"
        accessibilityHint="Shows the text below"
        autoCorrect={false}
        onChangeText={setTyped}
        style={styles.button}
        testID="field"
      />
      <Text>{`typed: ${typed}`}</Text>
      {result === undefined ? null : (
        <Text>{`${result.check} ${result.passed ? 'passed' : 'failed'}`}</Text>
      )}
      <Button id="details" onPress={onDetails} />
      {CHECKS.map((check) => (
        <Button
          key={check}
          id={check}
          onPress={() => {
            run(check, progress);
          }}
        />
      ))}
      <Animated.View style={[styles.progress, { transform: [{ scaleX: progress }] }]} />
    </ScrollView>
  );
}

/** The app of `scripts/android-engine-entry-test.sh`. It shows a spinner until the test server answers. */
export function EngineEntry(): ReactElement {
  const server = useAsyncData(testServer.waitForStart);
  const link = useLastLink();
  const [showsDetails, setShowsDetails] = useState(false);

  if (server.state.status === 'failed') {
    return <Text style={styles.page}>{`no test server: ${String(server.state.error)}`}</Text>;
  }
  if (server.state.status !== 'done') {
    return (
      <ScrollView contentContainerStyle={styles.page}>
        <ActivityIndicator size="large" />
        <Text>waiting for the test server</Text>
      </ScrollView>
    );
  }
  return showsDetails ? (
    <Details
      onBack={() => {
        setShowsDetails(false);
      }}
    />
  ) : (
    <Home
      link={link}
      onDetails={() => {
        setShowsDetails(true);
      }}
    />
  );
}

const styles = StyleSheet.create({
  page: { gap: 8, padding: 24, paddingTop: 72 },
  progress: { borderWidth: 1, height: 8 },
  button: { borderWidth: 1, height: 44, justifyContent: 'center' },
});
