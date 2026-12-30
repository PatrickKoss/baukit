import {
  createContext,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactElement,
  type ReactNode,
  type RefObject,
} from 'react';
import {
  Keyboard,
  Platform,
  StyleSheet,
  Text,
  type TextInput,
  View,
  type NativeScrollEvent,
  type NativeSyntheticEvent,
  type StyleProp,
  type ViewStyle,
} from 'react-native';

import { saveResult } from './result';

const SAMPLE_MARKER = 'BAUKIT_KEYBOARD_SAMPLE';
const SAMPLE_MS = 100;
const STILL_SAMPLES = 10;

interface Recorded {
  readonly fieldRef: RefObject<TextInput | null>;
  readonly submitRef: RefObject<View | null>;
  readonly firstRowRef: RefObject<View | null>;
  readonly onText: (text: string) => void;
  readonly onDrag: () => void;
  readonly onScroll: (event: NativeSyntheticEvent<NativeScrollEvent>) => void;
}

/** What the test did so far. The run script finds the numbers of each step by it. */
interface Step {
  readonly lines: number;
  readonly characters: number;
  readonly blocks: number;
  readonly drags: number;
}

const RecordedContext = createContext<Recorded | null>(null);

export function useRecorded(): Recorded {
  const recorded = useContext(RecordedContext);
  if (!recorded) throw new Error('the page has no ProbeRecorder');
  return recorded;
}

function edges(view: Pick<View, 'getBoundingClientRect'> | null): readonly number[] | null {
  if (!view) return null;
  const { top, bottom } = view.getBoundingClientRect();
  return [top, bottom];
}

function describeStep({ lines, characters, blocks, drags }: Step): string {
  return `${String(lines)} lines, ${String(characters)} characters, ${String(blocks)} blocks, ${String(drags)} drags`;
}

/**
 * Writes the positions on the page to the result file whenever they change, and shows the current
 * step with the scroll offset once nothing has moved for a second. The iOS run script waits for
 * that text. Android reads the screen itself, so there nothing is recorded.
 */
function useSamples(recorded: Recorded, readStep: () => Step & { offset: number }): string {
  const [status, setStatus] = useState('');
  useEffect(() => {
    if (Platform.OS !== 'ios') return undefined;
    const started = Date.now();
    const written: string[] = [];
    let last = '';
    let still = 0;
    const timer = setInterval(() => {
      const step = readStep();
      const keyboardTop = Keyboard.isVisible() ? (Keyboard.metrics()?.screenY ?? null) : null;
      const sample = {
        ...step,
        keyboardTop,
        field: edges(recorded.fieldRef.current),
        submit: edges(recorded.submitRef.current),
        firstRow: edges(recorded.firstRowRef.current),
      };
      const text = JSON.stringify(sample);
      still = text === last ? still + 1 : 0;
      if (still === 0) {
        last = text;
        written.push(`${SAMPLE_MARKER} ${JSON.stringify({ ms: Date.now() - started, ...sample })}`);
        saveResult(written.join('\n'));
      }
      const movement = still < STILL_SAMPLES ? 'moving' : `still at ${step.offset.toFixed(1)}`;
      const keyboard = keyboardTop === null ? 'keyboard closed' : 'keyboard open';
      setStatus(`${describeStep(step)}, ${keyboard}, ${movement}`);
    }, SAMPLE_MS);
    return () => {
      clearInterval(timer);
    };
  }, [readStep, recorded]);
  return status;
}

/** A fixed height, because a longer status must not move the page that is measured. */
const styles = StyleSheet.create({ status: { fontSize: 11, height: 32 } });

/** The growing pages of the keyboard probe, with a record of where everything was. */
export function ProbeRecorder({
  blocks,
  children,
  style,
}: {
  readonly blocks: number;
  readonly children: ReactNode;
  readonly style: StyleProp<ViewStyle>;
}): ReactElement {
  const fieldRef = useRef<TextInput>(null);
  const submitRef = useRef<View>(null);
  const firstRowRef = useRef<View>(null);
  const textRef = useRef('');
  const dragsRef = useRef(0);
  const offsetRef = useRef(0);
  const blocksRef = useRef(blocks);
  useEffect(() => {
    blocksRef.current = blocks;
  }, [blocks]);

  const { recorded, readStep } = useMemo(
    () => ({
      recorded: {
        fieldRef,
        submitRef,
        firstRowRef,
        onText: (value: string) => {
          textRef.current = value;
        },
        onDrag: () => {
          dragsRef.current += 1;
        },
        onScroll: (event: NativeSyntheticEvent<NativeScrollEvent>) => {
          offsetRef.current = event.nativeEvent.contentOffset.y;
        },
      },
      readStep: () => {
        const lines = textRef.current.split('\n').length - 1;
        return {
          lines,
          characters: textRef.current.length - lines,
          blocks: blocksRef.current,
          drags: dragsRef.current,
          offset: offsetRef.current,
        };
      },
    }),
    [],
  );
  const status = useSamples(recorded, readStep);

  return (
    <RecordedContext value={recorded}>
      <View style={style}>
        {Platform.OS === 'ios' ? (
          <Text numberOfLines={2} style={styles.status} testID="probe-status">
            {status}
          </Text>
        ) : null}
        {children}
      </View>
    </RecordedContext>
  );
}
