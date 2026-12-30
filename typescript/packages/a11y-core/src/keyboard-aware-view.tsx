import { useCallback, useEffect, useRef, useState, type ReactElement } from 'react';
import {
  Keyboard,
  Platform,
  StyleSheet,
  TextInput,
  View,
  type FocusEvent,
  type LayoutChangeEvent,
  type NativeSyntheticEvent,
  type ScrollViewProps,
  type ViewProps,
} from 'react-native';

import { afterPendingMounts, KeyboardPageContext, useKeyboardPage } from './keyboard-page.js';

/**
 * Props for the outermost vertical `ScrollView` or list of a page or dialog
 * with text fields. iOS insets the content above the keyboard, and on both
 * platforms the first tap on a button reaches the button instead of closing
 * the keyboard.
 */
export const keyboardAwareScrollProps = {
  automaticallyAdjustKeyboardInsets: true,
  keyboardShouldPersistTaps: 'handled',
} as const satisfies ScrollViewProps;

/**
 * Fills its parent and keeps its children above the keyboard on Android. The
 * bottom padding is the part of this view that the keyboard covers in the
 * window, so it is zero where the window itself shrinks. While the keyboard
 * covers the view, that padding replaces `paddingBottom` from `style`.
 *
 * The view shrinks after content that changes with the keyboard, for example
 * through `useKeyboardOpen`, is on the screen. Then it scrolls to the focused
 * field and its `KeyboardGroup`, because Android itself scrolls only to a field
 * that was visible before.
 *
 * On iOS it adds no padding, because `keyboardAwareScrollProps` insets the
 * content, and scrolls only for a `KeyboardGroup` or a `KeyboardAwareScrollView`
 * inside. On web it is a plain view.
 */
export function KeyboardAwareView({ onFocus, onLayout, style, ...props }: ViewProps): ReactElement {
  const viewRef = useRef<View>(null);
  const cancelPendingRef = useRef<() => void>(undefined);
  const [overlap, setOverlap] = useState(0);
  const { page, release, resume, showField } = useKeyboardPage(viewRef);
  const { follow } = page;

  const updateOverlap = useCallback(() => {
    if (Platform.OS !== 'android') {
      follow();
      return;
    }
    cancelPendingRef.current?.();
    if (!Keyboard.isVisible()) {
      setOverlap(0);
      return;
    }
    cancelPendingRef.current = afterPendingMounts(() => {
      viewRef.current?.measureInWindow((_x, y, _width, height) => {
        const keyboard = Keyboard.metrics();
        setOverlap(keyboard ? Math.max(0, y + height - keyboard.screenY) : 0);
      });
      cancelPendingRef.current = afterPendingMounts(() => {
        showField(true);
      });
    });
  }, [follow, showField]);

  useEffect(() => {
    const shown = Keyboard.addListener('keyboardDidShow', updateOverlap);
    const hidden = Keyboard.addListener('keyboardDidHide', () => {
      release();
      updateOverlap();
    });
    return () => {
      shown.remove();
      hidden.remove();
      cancelPendingRef.current?.();
    };
  }, [release, updateOverlap]);

  const handleLayout = (event: LayoutChangeEvent) => {
    updateOverlap();
    onLayout?.(event);
  };

  const handleFocus = (event: FocusEvent) => {
    release();
    follow();
    onFocus?.(event);
  };

  const typing = {
    onChange: (event: Pick<NativeSyntheticEvent<unknown>, 'target'>) => {
      if (event.target === TextInput.State.currentlyFocusedInput()) resume();
    },
  };

  return (
    <KeyboardPageContext value={page}>
      <View
        {...props}
        {...typing}
        ref={viewRef}
        onFocus={handleFocus}
        onLayout={handleLayout}
        style={[styles.fill, style, overlap > 0 && { paddingBottom: overlap }]}
      />
    </KeyboardPageContext>
  );
}

const styles = StyleSheet.create({
  fill: { flex: 1 },
});
