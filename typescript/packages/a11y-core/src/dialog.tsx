import { useCallback, useRef, useState, type PropsWithChildren, type ReactElement } from 'react';
import { Modal, Platform, StyleSheet, View } from 'react-native';

import { useDialogTurn } from './dialog-turn.js';
import type { HostRef } from './dom-boundary.js';
import { focusAccessibilityElement } from './native-focus.js';
import { useOverlayA11y, type DeferFocus } from './use-overlay-a11y.js';

export interface DialogProps {
  /**
   * Whether the dialog is open. Keep a dialog mounted and set this to false when another one opens
   * after it: iOS reports the end of a dialog only while it is mounted.
   */
  readonly visible: boolean;
  /** The name that a screen reader says. */
  readonly label: string;
  /** Runs on the Back button of Android and on Escape in a browser. */
  readonly onClose: () => void;
  /**
   * For a question about an open dialog. Render it as a direct child of that `Dialog`, not inside
   * its scroll view: on iOS it is a plain view that fills its parent, because a second `Modal`
   * would leave the first one on the screen when both close together. On Android and in a browser
   * it is a `Modal`.
   */
  readonly nested?: boolean | undefined;
  /** Where the screen readers of iOS and Android start. Defaults to the panel. */
  readonly titleRef?: HostRef | undefined;
  /** The button that opened the dialog. It gets the focus back. */
  readonly triggerRef?: HostRef | undefined;
  readonly testID?: string | undefined;
}

/**
 * A dialog that fills the window with a transparent panel. The children bring the backdrop, the
 * safe area and the scroll view.
 *
 * One dialog is open at a time. When one closes and another opens, the new one waits on iOS until
 * the first is gone. Opening one beside a dialog that stays open throws an error on every platform,
 * unless it is `nested`.
 */
export function Dialog({
  children,
  label,
  nested = false,
  onClose,
  testID,
  titleRef,
  triggerRef,
  visible,
}: PropsWithChildren<DialogProps>): ReactElement | null {
  const isWeb = Platform.OS === 'web';
  const isPlainView = nested && Platform.OS === 'ios';
  const turn = useDialogTurn(visible && !nested);
  const panelRef = useRef<View>(null);
  const [ready, setReady] = useState(false);
  if (!visible && ready) setReady(false);

  const focusTitle = useCallback<DeferFocus>(
    (focusPanel) => {
      if (!focusAccessibilityElement(titleRef)) focusPanel();
      return { cancel: () => undefined };
    },
    [titleRef],
  );
  const { containerProps } = useOverlayA11y({
    active: visible && ready,
    containerRef: panelRef,
    deferFocus: focusTitle,
    triggerRef,
  });

  const panel = (
    <View
      {...containerProps}
      {...(isWeb ? {} : { 'aria-label': label, role: 'dialog' as const })}
      {...(isPlainView
        ? {
            onLayout: () => {
              setReady(true);
            },
          }
        : {})}
      accessibilityViewIsModal
      ref={panelRef}
      style={isPlainView ? StyleSheet.absoluteFill : styles.panel}
      testID={testID}
    >
      {children}
    </View>
  );
  if (isPlainView) return visible ? panel : null;
  return (
    <Modal
      {...(isWeb ? { 'aria-label': label } : {})}
      animationType="none"
      onDismiss={turn.onDismiss}
      onRequestClose={onClose}
      onShow={() => {
        turn.onShow();
        setReady(true);
      }}
      transparent
      visible={nested ? visible : turn.presented}
    >
      {panel}
    </Modal>
  );
}

const styles = StyleSheet.create({
  panel: { flex: 1 },
});
