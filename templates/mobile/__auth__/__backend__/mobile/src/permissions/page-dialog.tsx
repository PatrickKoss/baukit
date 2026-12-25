import { useCallback, useRef, useState, type PropsWithChildren, type ReactElement } from 'react';
import { Modal, ScrollView, Text, View } from 'react-native';
import { focusAccessibilityElement, useOverlayA11y } from '@baukit/a11y-core';
import { keyboardAwareScrollProps, KeyboardAwareView } from '@baukit/a11y-core/native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';

import { ActionButton } from '../action-button';
import { useTheme } from '../theme';
import { Notice } from './notice';
import { usePermissionStyles } from './styles';
import { useTexts, type SectionFailure } from './texts';
import type { ButtonRef } from './use-section';

/** What a dialog needs to know about the change it asks for. */
export interface DialogState {
  readonly saving: boolean;
  readonly failure: SectionFailure | undefined;
  readonly opener: ButtonRef;
  readonly onClose: () => void;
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
  const { space } = useTheme().theme;
  const styles = usePermissionStyles();
  const insets = useSafeAreaInsets();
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
  const edges = {
    paddingTop: insets.top + space.medium,
    paddingBottom: insets.bottom + space.medium,
    paddingLeft: insets.left + space.medium,
    paddingRight: insets.right + space.medium,
  };
  return (
    <Modal
      animationType="none"
      onRequestClose={onClose}
      onShow={() => {
        setShown(true);
      }}
      transparent
      visible
    >
      <KeyboardAwareView>
        <ScrollView {...keyboardAwareScrollProps} contentContainerStyle={[styles.backdrop, edges]}>
          <View
            {...containerProps}
            accessibilityViewIsModal
            aria-label={title}
            ref={panel}
            role="dialog"
            style={styles.dialog}
            testID="dialog"
          >
            <Text accessibilityRole="header" ref={heading} style={styles.sectionTitle}>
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
