import { type ReactElement, useEffect, useRef, useState } from 'react';
import { ScrollView, StyleSheet, Text, View } from 'react-native';
import { announce, focusAccessibilityElement } from '@baukit/a11y-core';
import { useAsyncAction } from '@baukit/async/react';
import type { ProductProfileErasureResult } from '@baukit/data-contracts';
import { ApiError } from '@baukit/api-runtime';
import type {
  ProfileErasureOperation,
  ProfileErasurePollingOptions,
} from '@baukit/api-runtime/erasure';
import { useTranslation } from 'react-i18next';

import { ActionButton } from './action-button';
import { useTheme, type AppTheme } from './theme';

interface DeleteProfileScreenProps {
  readonly erase: () => Promise<ProductProfileErasureResult>;
  readonly poll?: (
    operationId: string,
    options: ProfileErasurePollingOptions,
  ) => Promise<ProfileErasureOperation>;
  readonly available?: boolean;
  /** Set while signed out: the idle screen asks for sign-in instead of confirmation. */
  readonly onSignIn?: () => void;
}

type State =
  'idle' | 'confirming' | 'erasing' | 'preparation-failure' | ProductProfileErasureResult;
type StatusError = 'unavailable' | 'expired' | null;
type Styles = ReturnType<typeof createStyles>;

const RESULT_MESSAGES = {
  erased: 'erasure.erased',
  pending: 'erasure.pending',
  ambiguous: 'erasure.ambiguous',
  'server-failure': 'erasure.serverFailure',
  'local-failure': 'erasure.localFailure',
  'signout-failure': 'erasure.signoutFailure',
} as const satisfies Record<ProductProfileErasureResult['status'], string>;

/** The translation key for the latest outcome; later stages win over earlier ones. */
function messageKey(
  state: State,
  statusError: StatusError,
  operation: ProfileErasureOperation | undefined,
): string | undefined {
  if (operation?.status === 'failed') return 'erasure.failed';
  if (operation?.status === 'completed') return 'erasure.erased';
  if (statusError === 'expired') return 'erasure.statusExpired';
  if (statusError === 'unavailable') return 'erasure.statusError';
  if (state === 'preparation-failure') return 'erasure.preparationFailure';
  if (state === 'erasing') return 'erasure.busy';
  return typeof state === 'string' ? undefined : RESULT_MESSAGES[state.status];
}

function isRetryable(state: State): boolean {
  if (state === 'preparation-failure') return true;
  return (
    typeof state !== 'string' && (state.status === 'server-failure' || state.status === 'ambiguous')
  );
}

interface StatusPolling {
  readonly operation: ProfileErasureOperation | undefined;
  readonly statusError: StatusError;
  readonly checking: boolean;
  readonly recheck: () => void;
}

function useStatusPolling(
  poll: DeleteProfileScreenProps['poll'],
  pendingId: string | null,
): StatusPolling {
  const [operation, setOperation] = useState<ProfileErasureOperation>();
  const [statusError, setStatusError] = useState<StatusError>(null);
  const [pollRound, setPollRound] = useState({ passNetworkHold: false });
  const [finishedRound, setFinishedRound] = useState<typeof pollRound>();

  useEffect(() => {
    if (poll === undefined || pendingId === null) return;
    const readStatus = poll;
    const operationId = pendingId;
    const controller = new AbortController();
    async function checkStatus(): Promise<void> {
      try {
        const next = await readStatus(operationId, {
          ...pollRound,
          signal: controller.signal,
        });
        if (!controller.signal.aborted) setOperation(next);
      } catch (cause) {
        if (!controller.signal.aborted) {
          setStatusError(
            cause instanceof ApiError && cause.status === 401 ? 'expired' : 'unavailable',
          );
        }
      } finally {
        if (!controller.signal.aborted) setFinishedRound(pollRound);
      }
    }
    void checkStatus();
    return () => {
      controller.abort();
    };
  }, [pendingId, poll, pollRound]);

  return {
    operation,
    statusError,
    checking: poll !== undefined && pendingId !== null && finishedRound !== pollRound,
    recheck: () => {
      setStatusError(null);
      setPollRound({ passNetworkHold: true });
    },
  };
}

interface Erasure {
  readonly state: State;
  readonly setConfirming: (confirming: boolean) => void;
  readonly submit: () => void;
}

function useErasure(erase: DeleteProfileScreenProps['erase']): Erasure {
  const [confirming, setConfirming] = useState(false);
  const { state, run } = useAsyncAction(erase);
  const idle = confirming ? 'confirming' : 'idle';
  const outcomes = { idle, running: 'erasing', failed: 'preparation-failure' } as const;
  return {
    state: state.status === 'done' ? state.value : outcomes[state.status],
    setConfirming,
    submit: () => {
      run();
    },
  };
}

interface ErasureActionsProps {
  readonly state: State;
  readonly available: boolean;
  readonly canCheck: boolean;
  readonly polling: StatusPolling;
  readonly setConfirming: (confirming: boolean) => void;
  readonly submit: () => void;
  readonly styles: Styles;
}

function ErasureActions({
  state,
  available,
  canCheck,
  polling,
  setConfirming,
  submit,
  styles,
}: ErasureActionsProps): ReactElement {
  const { t } = useTranslation('home');
  return (
    <>
      {state === 'idle' ? (
        <ActionButton
          disabled={!available}
          label={t('erasure.continue')}
          onPress={() => {
            setConfirming(true);
          }}
          secondary
        />
      ) : null}
      {state === 'confirming' ? (
        <View style={styles.actions}>
          <ActionButton
            label={t('erasure.cancel')}
            onPress={() => {
              setConfirming(false);
            }}
            secondary
          />
          <ActionButton
            label={t('erasure.confirm')}
            onPress={() => {
              submit();
            }}
          />
        </View>
      ) : null}
      {isRetryable(state) ? (
        <ActionButton
          label={t('erasure.retry')}
          onPress={() => {
            submit();
          }}
        />
      ) : null}
      {canCheck ? (
        <ActionButton
          disabled={polling.checking}
          label={t('erasure.checkStatus')}
          onPress={polling.recheck}
          secondary
        />
      ) : null}
    </>
  );
}

export function DeleteProfileScreen({
  erase,
  poll,
  available = true,
  onSignIn,
}: DeleteProfileScreenProps): ReactElement {
  const { t } = useTranslation('home');
  const { theme } = useTheme();
  const styles = createStyles(theme);
  const { state, setConfirming, submit } = useErasure(erase);
  const heading = useRef<Text>(null);
  const status = useRef<Text>(null);
  const pendingId =
    typeof state !== 'string' && state.status === 'pending' ? state.receipt.operationId : null;
  const polling = useStatusPolling(poll, pendingId);
  const key = messageKey(state, polling.statusError, polling.operation);
  const message = key === undefined ? undefined : t(key);
  const canCheck =
    polling.statusError !== 'expired' &&
    poll !== undefined &&
    pendingId !== null &&
    (polling.operation === undefined || polling.operation.status === 'pending');

  useEffect(() => {
    focusAccessibilityElement(message === undefined ? heading : status);
    if (message !== undefined) announce(message);
    else if (state === 'confirming') announce(t('erasure.confirmation'));
  }, [message, state, t]);

  return (
    <ScrollView contentContainerStyle={styles.content}>
      <Text ref={heading} accessibilityRole="header" style={styles.heading}>
        {t('erasure.title')}
      </Text>
      <Text style={styles.text}>
        {state === 'confirming' ? t('erasure.confirmation') : t('erasure.description')}
      </Text>
      {message === undefined ? null : (
        <Text ref={status} accessibilityLiveRegion="polite" style={styles.text}>
          {message}
        </Text>
      )}
      {state === 'idle' && onSignIn !== undefined ? (
        <>
          <Text style={styles.text}>{t('erasure.signInPrompt')}</Text>
          <ActionButton label={t('erasure.signIn')} onPress={onSignIn} />
        </>
      ) : (
        <ErasureActions
          state={state}
          available={available}
          canCheck={canCheck}
          polling={polling}
          setConfirming={setConfirming}
          submit={submit}
          styles={styles}
        />
      )}
    </ScrollView>
  );
}

function createStyles(theme: AppTheme) {
  return StyleSheet.create({
    content: { padding: theme.space.medium, gap: theme.space.medium },
    actions: { gap: theme.space.small },
    heading: { ...theme.font.bold, color: theme.color.text, fontSize: 24 },
    text: { ...theme.font.regular, color: theme.color.text, fontSize: 16 },
  });
}
