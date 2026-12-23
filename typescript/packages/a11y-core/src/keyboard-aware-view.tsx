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
 * iOS and web get a plain view. On iOS, `keyboardAwareScrollProps` does the work.
 */
export function KeyboardAwareView({ onLayout, style, ...props }: ViewProps): ReactElement {
  const viewRef = useRef<View>(null);
  const [overlap, setOverlap] = useState(0);

  const updateOverlap = useCallback(() => {
    if (Platform.OS !== 'android') return;
    if (!Keyboard.isVisible()) {
      setOverlap(0);
      return;
    }
    viewRef.current?.measureInWindow((_x, y, _width, height) => {
      const keyboard = Keyboard.metrics();
      setOverlap(keyboard ? Math.max(0, y + height - keyboard.screenY) : 0);
    });
  }, []);

  useEffect(() => {
    const shown = Keyboard.addListener('keyboardDidShow', updateOverlap);
    const hidden = Keyboard.addListener('keyboardDidHide', updateOverlap);
    return () => {
      shown.remove();
      hidden.remove();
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
