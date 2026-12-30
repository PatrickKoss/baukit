import type { ReactElement, ReactNode } from 'react';
import { Text, View } from 'react-native';
import { pendingActionState, type PendingAction } from '@baukit/api-runtime/pending-actions';

import { usePermissionStyles } from './styles';
import { useTexts, type Texts } from './texts';

/** The name of a question for a button and for the outcome. */
export function questionName({ t, question }: Texts, { kind, target }: PendingAction): string {
  const label = question(kind) ?? t('questions.unknownKind');
  return target?.name === undefined ? label : `${label}, "${target.name}"`;
}

function Answer({ action }: { readonly action: PendingAction }): ReactElement {
  const { t, time } = useTexts();
  const styles = usePermissionStyles();
  const { decidedAt, expiresAt, refusedSend } = action;
  const state = pendingActionState(action);
  const end = state === 'pending' ? expiresAt : (decidedAt ?? expiresAt);
  return (
    <>
      <Text style={styles.text}>{t(`questions.state.${state}`, { time: time(end) })}</Text>
      {refusedSend === undefined ? null : (
        <Text style={styles.text}>{t('questions.notSent', { time: time(refusedSend.at) })}</Text>
      )}
    </>
  );
}

function Target({ action }: { readonly action: PendingAction }): ReactElement {
  const { t } = useTexts();
  const styles = usePermissionStyles();
  const { outdated = false, target } = action;
  return (
    <>
      {target?.name === undefined ? null : (
        <View style={styles.quote}>
          <Text style={styles.text}>{target.name}</Text>
        </View>
      )}
      {outdated ? (
        <Text style={styles.text}>
          {t(target?.name === undefined ? 'questions.targetGone' : 'questions.targetChanged')}
        </Text>
      ) : null}
    </>
  );
}

/** One question: what, who asked, until when it waits or how it ended, and its buttons. */
export function QuestionRow({
  action,
  asker,
  children,
}: {
  readonly action: PendingAction;
  readonly asker: string | undefined;
  readonly children: ReactNode;
}): ReactElement {
  const { t, label, question, time } = useTexts();
  const styles = usePermissionStyles();
  const isWaiting = pendingActionState(action) === 'pending';
  const what = question(action.kind);
  const unnamed = t(action.via === 'api_token' ? 'questions.someToken' : 'questions.someAgent');
  return (
    <View style={styles.card} testID={`question-${action.id}`}>
      <Text accessibilityRole="header" aria-level={3} style={styles.name}>
        {what ?? t('questions.unknownKind')}
      </Text>
      {what === undefined
        ? action.permissions.map((scope) => (
            <Text key={scope} style={styles.text}>{`• ${label(scope)}`}</Text>
          ))
        : null}
      {isWaiting ? <Target action={action} /> : null}
      <Text style={styles.muted}>
        {t('questions.asked', { name: asker ?? unnamed, time: time(action.createdAt) })}
      </Text>
      <Answer action={action} />
      {isWaiting ? <View style={styles.actions}>{children}</View> : null}
    </View>
  );
}
