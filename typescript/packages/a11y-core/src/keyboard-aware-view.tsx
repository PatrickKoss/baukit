import { useCallback, useEffect, useRef, useState, type ReactElement } from 'react';
import {
  Keyboard,
  Platform,
  StyleSheet,
  View,
  type LayoutChangeEvent,
  type ScrollViewProps,
  type ViewProps,
} from 'react-native';

import { scrollToFocusedField } from './scroll-to-focused-field.js';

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

function afterPendingMounts(run: () => void): () => void {
  let frame = requestAnimationFrame(() => {
    frame = requestAnimationFrame(run);
  });
  return () => {
    cancelAnimationFrame(frame);
  };
}

/**
 * Fills its parent and keeps its children above the keyboard on Android. The
 * bottom padding is the part of this view that the keyboard covers in the
 * window, so it is zero where the window itself shrinks. While the keyboard
 * covers the view, that padding replaces `paddingBottom` from `style`.
 *
 * The view shrinks after content that changes with the keyboard, for example
 * through `useKeyboardOpen`, is on the screen. Then it scrolls to the focused
 * field, because Android itself scrolls only to a field that was visible before.
 *
 * iOS and web get a plain view. On iOS, `keyboardAwareScrollProps` does the work.
 */
export function KeyboardAwareView({ onLayout, style, ...props }: ViewProps): ReactElement {
  const viewRef = useRef<View>(null);
  const cancelPendingRef = useRef<() => void>(undefined);
  const [overlap, setOverlap] = useState(0);

  const updateOverlap = useCallback(() => {
    if (Platform.OS !== 'android') return;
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
        if (viewRef.current) scrollToFocusedField(viewRef.current);
      });
    });
  }, []);

  useEffect(() => {
    const shown = Keyboard.addListener('keyboardDidShow', updateOverlap);
    const hidden = Keyboard.addListener('keyboardDidHide', updateOverlap);
    return () => {
      shown.remove();
      hidden.remove();
      cancelPendingRef.current?.();
    };
  }, [updateOverlap]);

  const handleLayout = (event: LayoutChangeEvent) => {
    updateOverlap();
    onLayout?.(event);
  };

  return (
    <View
      {...props}
      ref={viewRef}
      onLayout={handleLayout}
      style={[styles.fill, style, overlap > 0 && { paddingBottom: overlap }]}
    />
  );
}

const styles = StyleSheet.create({
  fill: { flex: 1 },
});
