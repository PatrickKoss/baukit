import { useCallback, useRef, useState, type PropsWithChildren, type ReactElement } from 'react';
import { Modal, Platform, ScrollView, Text, View } from 'react-native';
import { focusAccessibilityElement, useOverlayA11y } from '@baukit/a11y-core';
import { keyboardAwareScrollProps, KeyboardAwareView } from '@baukit/a11y-core/native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';

import { ActionButton } from '../action-button';
import { Notice } from './notice';
import { usePermissionStyles } from './styles';
import { useTexts, type SectionFailure } from './texts';
import type { ButtonRef } from './use-section';

/** The `Modal` of React Native for Web is the dialog there. On iOS and Android the panel is it. */
const IS_WEB = Platform.OS === 'web';

/** What a dialog needs to know about the change it asks for. */
export interface DialogState {
  readonly saving: boolean;
  readonly failure: SectionFailure | undefined;
  readonly opener: ButtonRef;
  readonly onClose: () => void;
}

/** Moves the focus to the title when the dialog is shown, and back to its opener at the end. */
function useDialogFocus({ opener, onClose }: Pick<DialogState, 'opener' | 'onClose'>) {
  const [shown, setShown] = useState(false);
  const panel = useRef<View>(null);
  const heading = useRef<Text>(null);
  const focusHeading = useCallback(() => {
    focusAccessibilityElement(heading);
    return { cancel: () => undefined };
  }, []);
  const { containerProps } = useOverlayA11y({
    active: shown,
    containerRef: panel,
    deferFocus: focusHeading,
    onEscape: onClose,
    triggerRef: opener,
  });
  return { containerProps, heading, panel, setShown };
}

/** A dialog with the outcome of its change and the buttons to cancel and to submit. */
export function PageDialog({
  title,
  submit,
  onSubmit,
  saving,
  failure,
  opener,
  onClose,
  children,
}: PropsWithChildren<
  DialogState & {
    readonly title: string;
    readonly submit: string;
    readonly onSubmit: () => void;
  }
>): ReactElement {
  const { t, failure: failureText } = useTexts();
  const styles = usePermissionStyles();
  const insets = useSafeAreaInsets();
  const { containerProps, heading, panel, setShown } = useDialogFocus({ opener, onClose });
  const edges = {
    paddingTop: insets.top,
    paddingBottom: insets.bottom,
    paddingLeft: insets.left,
    paddingRight: insets.right,
  };
  const spoken = { 'aria-label': title };
  return (
    <Modal
      {...(IS_WEB ? spoken : {})}
      animationType="none"
      onRequestClose={onClose}
      onShow={() => {
        setShown(true);
      }}
      transparent
      visible
    >
      <KeyboardAwareView style={[styles.backdrop, edges]} testID="dialog-backdrop">
        <ScrollView
          {...keyboardAwareScrollProps}
          contentContainerStyle={styles.dialogScroll}
          testID="dialog-scroll"
        >
          <View
            {...containerProps}
            {...(IS_WEB ? {} : { ...spoken, role: 'dialog' })}
            accessibilityViewIsModal
            ref={panel}
            style={styles.dialog}
            testID="dialog"
          >
            <Text
              accessibilityRole="header"
              aria-level={2}
              ref={heading}
              style={styles.sectionTitle}
            >
              {title}
            </Text>
            {children}
            <Notice text={failure === undefined ? undefined : failureText(failure)} tone="error" />
            <Notice text={saving ? t('saving') : undefined} tone="muted" />
            <View style={styles.actions}>
              <ActionButton label={t('cancel')} onPress={onClose} secondary />
              <ActionButton label={submit} onPress={onSubmit} />
            </View>
          </View>
        </ScrollView>
      </KeyboardAwareView>
    </Modal>
  );
}

export function ConfirmDialog({
  title,
  text,
  confirm,
  onConfirm,
  ...state
}: DialogState & {
  readonly title: string;
  readonly text: string;
  readonly confirm: string;
  readonly onConfirm: () => void;
}): ReactElement {
  const styles = usePermissionStyles();
  return (
    <PageDialog {...state} onSubmit={onConfirm} submit={confirm} title={title}>
      <Text style={styles.text}>{text}</Text>
    </PageDialog>
  );
}
