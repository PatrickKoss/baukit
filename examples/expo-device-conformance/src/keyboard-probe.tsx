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
import { ProbeRecorder, useRecorded } from './keyboard-recorder';

const BOTTOM_INSET = 48;
const BLOCK = 192;
const STATUS_BAR = 64;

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
  const [text, setText] = useState('');
  const { fieldRef, onText, submitRef } = useRecorded();
  return (
    <>
      <Group testID="group">
        <TextInput
          accessibilityLabel="field"
          accessibilityHint="Grows with each line"
          autoCorrect={false}
          disableFullscreenUI
          multiline
          onChangeText={(next) => {
            setText(next);
            onText(next);
          }}
          ref={fieldRef}
          style={styles.growing}
          testID="field"
          value={text}
        />
        <View ref={submitRef}>
          <SubmitButton />
        </View>
      </Group>
      <View style={styles.betweenFields} />
      <Field id="second" />
      <View style={styles.belowFields} />
    </>
  );
}

const ROWS_ABOVE = Array.from({ length: 10 }, (_, index) => `row-${String(index + 1)}`);

/** A row whose place on the screen tells how far the page is scrolled. */
function Row({ id }: { readonly id: string }): ReactElement {
  const { firstRowRef } = useRecorded();
  return (
    <View ref={id === ROWS_ABOVE[0] ? firstRowRef : undefined} style={styles.control} testID={id}>
      <Text>{id}</Text>
    </View>
  );
}

/** A button outside the scroll view, which adds content above the rows of `children`. */
function GrowingPage({
  children,
  wrapped,
}: {
  readonly children: (added: ReactElement) => ReactNode;
  readonly wrapped: boolean;
}): ReactElement {
  const [blocks, setBlocks] = useState(0);
  return (
    <ProbeRecorder blocks={blocks} style={styles.growingPage}>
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
      <Frame wrapped={wrapped}>{children(<View style={{ height: blocks * BLOCK }} />)}</Frame>
    </ProbeRecorder>
  );
}

/**
 * React Native takes a swipe for a tap when the phone was too busy to scroll during it. With
 * `handled` that closes the keyboard, and the steps that follow measure nothing.
 */
const keepKeyboardOpen = { keyboardShouldPersistTaps: 'always' } as const;

function GroupScroll({
  added,
  wrapped,
}: {
  readonly added: ReactElement;
  readonly wrapped: boolean;
}): ReactElement {
  const Scroll = wrapped ? KeyboardAwareScrollView : ScrollView;
  const { onDrag, onScroll } = useRecorded();
  return (
    <Scroll
      {...(wrapped ? keyboardAwareScrollProps : {})}
      {...keepKeyboardOpen}
      onScroll={onScroll}
      onScrollBeginDrag={onDrag}
      scrollEventThrottle={16}
      testID="scroll"
    >
      {added}
      {ROWS_ABOVE.map((id) => (
        <Row id={id} key={id} />
      ))}
      <MessageForm wrapped={wrapped} />
    </Scroll>
  );
}

function GroupPage({ wrapped }: { readonly wrapped: boolean }): ReactElement {
  return (
    <GrowingPage wrapped={wrapped}>
      {(added) => <GroupScroll added={added} wrapped={wrapped} />}
    </GrowingPage>
  );
}

function renderScrollView(props: ScrollViewProps): ReactElement<ScrollViewProps> {
  return <KeyboardAwareScrollView {...props} />;
}

function GroupList({ wrapped }: { readonly wrapped: boolean }): ReactElement {
  return (
    <GrowingPage wrapped={wrapped}>
      {(added) => (
        <FlatList
          {...(wrapped ? keyboardAwareScrollProps : {})}
          {...keepKeyboardOpen}
          {...(wrapped ? { renderScrollComponent: renderScrollView } : {})}
          data={ROWS_ABOVE}
          keyExtractor={(id) => id}
          ListFooterComponent={<MessageForm wrapped={wrapped} />}
          ListHeaderComponent={added}
          renderItem={({ item }) => <Row id={item} />}
          testID="scroll"
        />
      )}
    </GrowingPage>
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
          <GroupList wrapped={wrapped} />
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
  growingPage: { flex: 1, paddingTop: STATUS_BAR },
  control: { borderWidth: 1, height: 48, justifyContent: 'center' },
  bottomForm: { flexGrow: 1, justifyContent: 'flex-end', minHeight: 1000 },
  growing: { borderWidth: 1, minHeight: 48 },
  aboveFields: { height: 700 },
  betweenFields: { height: 320 },
  belowFields: { height: 900 },
  backdrop: { flexGrow: 1, justifyContent: 'center', padding: 24 },
  panel: { borderWidth: 1, gap: 12, padding: 16 },
  dialogText: { height: 240 },
  tabBar: { height: 72 + BOTTOM_INSET },
});
