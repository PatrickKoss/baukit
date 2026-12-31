import { useRef, type ReactElement, type ReactNode } from 'react';
import { Text, View } from 'react-native';
import type { AgentGrant, ApiToken, Permission } from '@baukit/api-runtime/permissions';
import { useTranslation } from 'react-i18next';

import { ActionButton } from '../action-button';
import { Notice } from './notice';
import { useObjectTexts } from './object-texts';
import { usePermissionStyles } from './styles';
import { useTexts } from './texts';
import type { AccountLoad } from './use-account-load';
import type { ButtonRef, Section } from './use-section';

export function RowButton({
  text,
  name,
  onPress,
}: {
  readonly text: string;
  readonly name: string;
  readonly onPress: (button: ButtonRef) => void;
}): ReactElement {
  const { t } = useTexts();
  const button = useRef<View>(null);
  const spoken = { label: `${text}: ${name}`, hint: t('opensDialog') };
  return (
    <ActionButton
      buttonRef={button}
      label={text}
      onPress={() => {
        onPress(button);
      }}
      secondary
      spoken={spoken}
    />
  );
}

export function LoadFailure({
  text,
  onRetry,
}: {
  readonly text: string;
  readonly onRetry: () => void;
}): ReactElement {
  const { t } = useTranslation('status');
  const styles = usePermissionStyles();
  return (
    <View style={styles.field}>
      <Notice text={text} tone="error" />
      <View style={styles.actions}>
        <ActionButton label={t('retry')} onPress={onRetry} secondary />
      </View>
    </View>
  );
}

/** One token or agent: what it is, what it may do, how long, and its buttons. */
export function CredentialRow({
  name,
  detail,
  credential,
  known,
  noPermissions,
  children,
}: {
  readonly name: string;
  readonly detail: string;
  readonly credential: ApiToken | AgentGrant;
  readonly known: readonly Permission[] | undefined;
  readonly noPermissions?: string;
  readonly children: ReactNode;
}): ReactElement {
  const { t, asksFirst, day, label, limits, state } = useTexts();
  const objects = useObjectTexts();
  const styles = usePermissionStyles();
  const { createdAt, lastUsedAt, permissions } = credential;
  return (
    <View style={styles.card} testID={`credential-${credential.id}`}>
      <Text accessibilityRole="header" aria-level={3} style={styles.name}>
        {name}
      </Text>
      <Text style={styles.muted}>{detail}</Text>
      <Text style={styles.text}>{state(credential)}</Text>
      {permissions.length === 0 ? <Text style={styles.muted}>{noPermissions}</Text> : null}
      {permissions.map((scope) => (
        <Text key={scope} style={styles.text}>{`• ${label(scope)}`}</Text>
      ))}
      {[...objects.chosen(credential), ...asksFirst(credential), ...limits(known, credential)].map(
        (line) => (
          <Text key={line} style={styles.text}>
            {line}
          </Text>
        ),
      )}
      <Text style={styles.muted}>{t('created', { date: day(createdAt) })}</Text>
      <Text style={styles.muted}>
        {lastUsedAt === undefined ? t('neverUsed') : t('lastUsed', { date: day(lastUsedAt) })}
      </Text>
      <View style={styles.actions}>{children}</View>
    </View>
  );
}

function Rows<T extends { readonly id: string }>({
  load: { latest, retry, state },
  failed,
  loading,
  empty,
  row,
}: {
  readonly load: AccountLoad<readonly T[]>;
  readonly failed: string;
  readonly loading: string;
  readonly empty: string;
  readonly row: (credential: T) => ReactNode;
}): ReactElement {
  const styles = usePermissionStyles();
  return (
    <>
      {state.status === 'failed' ? <LoadFailure onRetry={retry} text={failed} /> : null}
      {state.status === 'running' && latest === undefined ? (
        <Text style={styles.muted}>{loading}</Text>
      ) : null}
      {latest?.length === 0 ? <Text style={styles.muted}>{empty}</Text> : null}
      {latest?.map(row)}
    </>
  );
}

/** A panel with its heading, its explanation, the outcome of the last change and the list. */
export function CredentialSection<T extends { readonly id: string }, Dialog>({
  title,
  text,
  section,
  children,
  ...rows
}: Parameters<typeof Rows<T>>[0] & {
  readonly title: string;
  readonly text: string;
  readonly section: Section<Dialog>;
  readonly children?: ReactNode;
}): ReactElement {
  const { failure: failureText } = useTexts();
  const styles = usePermissionStyles();
  const { dialog, failure, heading, message } = section;
  const lateFailure = dialog === undefined ? failure : undefined;
  return (
    <View style={styles.section}>
      <Text accessibilityRole="header" aria-level={2} ref={heading} style={styles.sectionTitle}>
        {title}
      </Text>
      <Text style={styles.muted}>{text}</Text>
      <Notice text={message} tone="done" />
      <Notice
        text={lateFailure === undefined ? undefined : failureText(lateFailure)}
        tone="error"
      />
      {children}
      <Rows {...rows} />
    </View>
  );
}
