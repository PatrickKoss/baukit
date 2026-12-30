import {
  KeyboardAwareScrollView,
  keyboardAwareScrollProps,
  KeyboardAwareView,
  KeyboardGroup,
  useKeyboardOpen,
} from '@baukit/a11y-core/native';
import { useRef, useState, type ReactElement, type ReactNode } from 'react';
import {
  FlatList,
  LogBox,
  Modal,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  TextInput,
  View,
  type ScrollViewProps,
} from 'react-native';

import type { ProbeSettings } from './keyboard-probe-link';

const BOTTOM_INSET = 48;
const ABOVE_FIELDS = 700;
const BLOCK = 96;

LogBox.ignoreAllLogs();

function Field({
  id,
  onNext,
  ref,
}: {
  readonly id: string;
  readonly onNext?: () => void;
  readonly ref?: React.Ref<TextInput>;
}): ReactElement {
  return (
    <TextInput
      ref={ref}
      accessibilityLabel={id}
      accessibilityHint="Opens the keyboard"
      autoCorrect={false}
      disableFullscreenUI
      onSubmitEditing={onNext}
      returnKeyType={onNext ? 'next' : 'done'}
      style={styles.control}
      submitBehavior={onNext ? 'submit' : 'blurAndSubmit'}
      testID={id}
    />
  );
}

function SubmitButton(): ReactElement {
  const [submits, setSubmits] = useState(0);
  return (
    <Pressable
      accessibilityRole="button"
      onPress={() => {
        setSubmits((count) => count + 1);
      }}
      style={styles.control}
      testID="submit"
    >
      <Text>{`Submitted ${String(submits)}`}</Text>
    </Pressable>
  );
}

function Frame({
  children,
  wrapped,
}: {
  readonly children: ReactNode;
  readonly wrapped: boolean;
}): ReactElement {
  return wrapped ? (
    <KeyboardAwareView testID="frame">{children}</KeyboardAwareView>
  ) : (
    <View style={styles.fill} testID="frame">
      {children}
    </View>
  );
}

function BottomForm({ inset }: { readonly inset: number }): ReactElement {
  return (
    <ScrollView
      {...keyboardAwareScrollProps}
      contentContainerStyle={[styles.bottomForm, { paddingBottom: inset }]}
      testID="scroll"
    >
      <Field id="field" />
      <SubmitButton />
    </ScrollView>
  );
}

function MiddleForm(): ReactElement {
  const second = useRef<TextInput>(null);
  return (
    <ScrollView {...keyboardAwareScrollProps} testID="scroll">
      <View style={styles.aboveFields} />
      <Field
        id="field"
        onNext={() => {
          second.current?.focus();
        }}
      />
      <View style={styles.betweenFields} />
      <Field id="second" ref={second} />
      <View style={styles.belowFields} />
    </ScrollView>
  );
}

function DialogForm(): ReactElement {
  return (
    <ScrollView
      {...keyboardAwareScrollProps}
      contentContainerStyle={styles.backdrop}
      testID="scroll"
    >
      <View style={styles.panel} testID="panel">
        <View style={styles.dialogText}>
          <Text>Enter the code from your message.</Text>
        </View>
        <Field id="field" />
        <SubmitButton />
        <Pressable accessibilityRole="button" style={styles.control} testID="cancel">
          <Text>Cancel</Text>
        </Pressable>
      </View>
    </ScrollView>
  );
}

function MessageForm({ wrapped }: { readonly wrapped: boolean }): ReactElement {
  const Group = wrapped ? KeyboardGroup : View;
  return (
    <>
      <Group testID="group">
        <TextInput
          accessibilityLabel="field"
          accessibilityHint="Grows with each line"
          autoCorrect={false}
          disableFullscreenUI
          multiline
          style={styles.growing}
          testID="field"
        />
        <SubmitButton />
      </Group>
      <View style={styles.betweenFields} />
      <Field id="second" />
      <View style={styles.belowFields} />
    </>
  );
}

/** A growing field with its button, and a button outside the scroll view that adds content above both. */
function GroupPage({ wrapped }: { readonly wrapped: boolean }): ReactElement {
  const [blocks, setBlocks] = useState(0);
  const Scroll = wrapped ? KeyboardAwareScrollView : ScrollView;
  return (
    <View style={styles.fill}>
      <Pressable
        accessibilityRole="button"
        onPress={() => {
          setBlocks((count) => count + 1);
        }}
        style={styles.control}
        testID="add-above"
      >
        <Text>{`Blocks above ${String(blocks)}`}</Text>
      </Pressable>
      <Frame wrapped={wrapped}>
        <Scroll {...keyboardAwareScrollProps} testID="scroll">
          <View style={{ height: ABOVE_FIELDS + blocks * BLOCK }} />
          <MessageForm wrapped={wrapped} />
        </Scroll>
      </Frame>
    </View>
  );
}

const LIST_ROWS = Array.from({ length: 12 }, (_, index) => `Row ${String(index + 1)}`);

function renderScrollView(props: ScrollViewProps): ReactElement<ScrollViewProps> {
  return <KeyboardAwareScrollView {...props} />;
}

function GroupList({ wrapped }: { readonly wrapped: boolean }): ReactElement {
  return (
    <FlatList
      {...keyboardAwareScrollProps}
      {...(wrapped ? { renderScrollComponent: renderScrollView } : {})}
      data={LIST_ROWS}
      keyExtractor={(row) => row}
      ListFooterComponent={<MessageForm wrapped={wrapped} />}
      renderItem={({ item }) => (
        <View style={styles.control}>
          <Text>{item}</Text>
        </View>
      )}
      testID="scroll"
    />
  );
}

function TabPage({ children }: { readonly children: ReactNode }): ReactElement {
  return (
    <View style={styles.fill}>
      {children}
      <View style={styles.tabBar} testID="tab-bar">
        <Text>Tabs</Text>
      </View>
    </View>
  );
}

/** One screen per layout for the keyboard checks of the Android run script. */
export function KeyboardProbe({ layout, wrapped }: ProbeSettings): ReactElement {
  const keyboardOpen = useKeyboardOpen();

  switch (layout) {
    case 'page':
      return (
        <TabPage>
          <Frame wrapped={wrapped}>
            <BottomForm inset={0} />
          </Frame>
        </TabPage>
      );
    case 'middle':
      return (
        <TabPage>
          <Frame wrapped={wrapped}>
            <MiddleForm />
          </Frame>
        </TabPage>
      );
    case 'group':
      return (
        <TabPage>
          <GroupPage wrapped={wrapped} />
        </TabPage>
      );
    case 'list':
      return (
        <TabPage>
          <Frame wrapped={wrapped}>
            <GroupList wrapped={wrapped} />
          </Frame>
        </TabPage>
      );
    case 'modal':
      return (
        <Modal supportedOrientations={['portrait', 'landscape']} visible>
          <Frame wrapped={wrapped}>
            <BottomForm inset={keyboardOpen ? 0 : BOTTOM_INSET} />
          </Frame>
        </Modal>
      );
    case 'dialog':
      return (
        <Modal supportedOrientations={['portrait', 'landscape']} transparent visible>
          <Frame wrapped={wrapped}>
            <DialogForm />
          </Frame>
        </Modal>
      );
  }
}

const styles = StyleSheet.create({
  fill: { flex: 1 },
  control: { borderWidth: 1, height: 48, justifyContent: 'center' },
  bottomForm: { flexGrow: 1, justifyContent: 'flex-end', minHeight: 1000 },
  growing: { borderWidth: 1, minHeight: 48 },
  aboveFields: { height: ABOVE_FIELDS },
  betweenFields: { height: 320 },
  belowFields: { height: 900 },
  backdrop: { flexGrow: 1, justifyContent: 'center', padding: 24 },
  panel: { borderWidth: 1, gap: 12, padding: 16 },
  dialogText: { height: 240 },
  tabBar: { height: 72 + BOTTOM_INSET },
});
