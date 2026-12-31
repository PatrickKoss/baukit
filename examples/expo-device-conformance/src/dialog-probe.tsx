import { Dialog } from '@baukit/a11y-core/native';
import { useState, type PropsWithChildren, type ReactElement } from 'react';
import { LogBox, Modal, Pressable, StyleSheet, Text, View } from 'react-native';

export const DIALOG_PROBE_LINK = 'baukit-conformance://dialogs';

const SCENES = ['after', 'nested', 'plain-beside', 'plain-nested'] as const;

type Scene = (typeof SCENES)[number];

LogBox.ignoreAllLogs();

function Button({
  id,
  onPress,
  text = id,
}: {
  readonly id: string;
  readonly onPress: () => void;
  readonly text?: string;
}): ReactElement {
  return (
    <Pressable
      accessibilityRole="button"
      accessibilityHint="Changes the dialogs"
      onPress={onPress}
      style={styles.button}
      testID={id}
    >
      <Text>{text}</Text>
    </Pressable>
  );
}

function Card({
  children,
  name,
  top,
}: PropsWithChildren<{ readonly name: string; readonly top: `${number}%` }>): ReactElement {
  return (
    <View style={[styles.card, { top }]}>
      <Text>{`${name} is open`}</Text>
      {children}
    </View>
  );
}

/**
 * A form that opens a question, with `Dialog` and with the plain `Modal` of React Native. The page
 * counts the taps that reach it, so a dialog that stays on the screen shows even without content.
 */
export function DialogProbe(): ReactElement {
  const [scene, setScene] = useState<Scene>();
  const [asks, setAsks] = useState(false);
  const [taps, setTaps] = useState(0);
  const closeAll = (): void => {
    setScene(undefined);
    setAsks(false);
  };
  const form = (
    <Card name="form" top="10%">
      <Button
        id="ask"
        onPress={() => {
          setAsks(true);
        }}
      />
      <Button id="close-form" onPress={closeAll} />
    </Card>
  );
  const question = (
    <Card name="question" top="50%">
      <Button id="close-all" onPress={closeAll} />
    </Card>
  );
  const isAfter = scene === 'after';
  const isNested = scene === 'nested';
  const isPlainBeside = scene === 'plain-beside';
  const isPlainNested = scene === 'plain-nested';
  return (
    <View style={styles.page}>
      {SCENES.map((name) => (
        <Button
          id={name}
          key={name}
          onPress={() => {
            setScene(name);
          }}
        />
      ))}
      <View style={styles.taps}>
        <Button
          id="taps"
          onPress={() => {
            setTaps(taps + 1);
          }}
          text={`${String(taps)} taps`}
        />
      </View>

      <Dialog label="Question" onClose={closeAll} visible={isAfter && asks}>
        {question}
      </Dialog>
      <Dialog label="Form" onClose={closeAll} visible={isAfter && !asks}>
        {form}
      </Dialog>

      <Dialog label="Form" onClose={closeAll} visible={isNested}>
        {form}
        <Dialog label="Question" nested onClose={closeAll} visible={isNested && asks}>
          {question}
        </Dialog>
      </Dialog>

      <Modal onRequestClose={closeAll} transparent visible={isPlainBeside}>
        {form}
      </Modal>
      <Modal onRequestClose={closeAll} transparent visible={isPlainBeside && asks}>
        {question}
      </Modal>

      <Modal onRequestClose={closeAll} transparent visible={isPlainNested}>
        {form}
        <Modal onRequestClose={closeAll} transparent visible={isPlainNested && asks}>
          {question}
        </Modal>
      </Modal>
    </View>
  );
}

const styles = StyleSheet.create({
  button: { padding: 12, borderWidth: 1 },
  card: {
    position: 'absolute',
    left: 24,
    right: 24,
    padding: 12,
    gap: 12,
  },
  page: { flex: 1, paddingTop: 80, paddingHorizontal: 24, gap: 12 },
  taps: { position: 'absolute', bottom: '8%', left: 24, right: 24 },
});
