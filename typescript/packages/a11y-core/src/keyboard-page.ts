import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type RefObject,
} from 'react';
import { Keyboard, type HostInstance } from 'react-native';

import {
  focusedFieldHeight,
  isSameHeight,
  scrollToFocusedField,
} from './scroll-to-focused-field.js';

type Remove = () => void;

/** What a `KeyboardAwareView` offers to the components inside it. */
interface KeyboardPage {
  readonly addGroup: (group: HostInstance) => Remove;
  readonly addInnerPage: (view: HostInstance) => Remove;
  readonly addScrollView: () => Remove;
  /** Scrolls to the focused field and its group once the last change is on the screen. */
  readonly follow: () => void;
  /** Leaves the page where a person scrolled it, until they type. */
  readonly hold: () => void;
  readonly isHeld: boolean;
}

export const KeyboardPageContext = createContext<KeyboardPage | null>(null);

/**
 * Runs after what React has rendered is mounted. Fabric runs a view command
 * before the mounts of the same frame, so the first frame mounts and only a
 * command from the second one meets the new layout.
 */
export function afterPendingMounts(run: () => void): () => void {
  let frame = requestAnimationFrame(() => {
    frame = requestAnimationFrame(run);
  });
  return () => {
    cancelAnimationFrame(frame);
  };
}

function useMarkedViews(): {
  readonly add: (view: HostInstance) => Remove;
  readonly viewsRef: RefObject<ReadonlySet<HostInstance>>;
} {
  const viewsRef = useRef<ReadonlySet<HostInstance>>(new Set());
  const add = useCallback((view: HostInstance): Remove => {
    viewsRef.current = new Set([...viewsRef.current, view]);
    return () => {
      viewsRef.current = new Set([...viewsRef.current].filter((other) => other !== view));
    };
  }, []);
  return { add, viewsRef };
}

interface KeyboardPageControls {
  readonly page: KeyboardPage;
  /** Goes back to the focused field and its group after a scroll by hand. */
  readonly resume: () => void;
  /** Lets the page follow again after a scroll by hand. */
  readonly release: () => void;
  readonly showField: (alignsTallField: boolean) => void;
}

/** Keeps the focused field of a `KeyboardAwareView` and its group in the visible part. */
export function useKeyboardPage(viewRef: RefObject<HostInstance | null>): KeyboardPageControls {
  const { add: addGroup, viewsRef: groupsRef } = useMarkedViews();
  const { add: addInnerPage, viewsRef: innerPagesRef } = useMarkedViews();
  const scrollViewsRef = useRef(0);
  const heldRef = useRef<{ readonly fieldHeight: number | undefined }>(undefined);
  const cancelPendingRef = useRef<() => void>(undefined);
  const [isHeld, setIsHeld] = useState(false);
  const outerPage = useContext(KeyboardPageContext)?.addInnerPage;

  useEffect(
    () => (viewRef.current ? outerPage?.(viewRef.current) : undefined),
    [outerPage, viewRef],
  );
  useEffect(() => () => cancelPendingRef.current?.(), []);

  const release = useCallback(() => {
    heldRef.current = undefined;
    setIsHeld(false);
  }, []);

  const hold = useCallback(() => {
    if (!Keyboard.isVisible()) return;
    heldRef.current = { fieldHeight: focusedFieldHeight() };
    setIsHeld(true);
  }, []);

  const showField = useCallback(
    (alignsTallField: boolean) => {
      const view = viewRef.current;
      if (!view || !Keyboard.isVisible()) return;
      const held = heldRef.current;
      if (held && isSameHeight(held.fieldHeight, focusedFieldHeight())) return;
      release();
      const page = { view, groups: groupsRef.current, innerPages: innerPagesRef.current };
      scrollToFocusedField(page, alignsTallField);
    },
    [groupsRef, innerPagesRef, release, viewRef],
  );

  const follow = useCallback(() => {
    const isUsed = scrollViewsRef.current > 0 || groupsRef.current.size > 0;
    if (!isUsed || !Keyboard.isVisible()) return;
    cancelPendingRef.current?.();
    cancelPendingRef.current = afterPendingMounts(() => {
      showField(false);
    });
  }, [groupsRef, showField]);

  const resume = useCallback(() => {
    if (!heldRef.current) return;
    release();
    follow();
  }, [follow, release]);

  const addScrollView = useCallback((): Remove => {
    scrollViewsRef.current += 1;
    return () => {
      scrollViewsRef.current -= 1;
    };
  }, []);

  const page = useMemo<KeyboardPage>(
    () => ({ addGroup, addInnerPage, addScrollView, follow, hold, isHeld }),
    [addGroup, addInnerPage, addScrollView, follow, hold, isHeld],
  );
  return { page, release, resume, showField };
}
