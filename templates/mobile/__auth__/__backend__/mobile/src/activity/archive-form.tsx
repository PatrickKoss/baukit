import { useEffect, useRef, useState, type ReactElement } from 'react';
import { View, type TextInput } from 'react-native';
import { KeyboardGroup } from '@baukit/a11y-core/native';
import {
  initialArchivePeriod,
  planArchivePeriod,
  type ArchivePeriodForm,
  type ArchivePeriodProblem,
} from '@baukit/api-runtime/activity';
import { useAsyncAction } from '@baukit/async/react';
import { useLocalSearchParams, useNavigation } from 'expo-router';

import { ActionButton } from '../action-button';
import { useAuth } from '../auth';
import { TextField } from '../permissions/form-fields';
import { Notice } from '../permissions/notice';
import { usePermissionStyles } from '../permissions/styles';
import { useTheme } from '../theme';
{% if context.pwa and not context.web %}import { rememberSignInReturn } from '../web-sign-in-return';
{% endif %}import type { ActivityTexts } from './texts';
import type { ArchiveRequests } from './use-archive';

/** The period, which a sign-in of the web build brings back in the address. It leaves the address, so no other account sees it. */
function usePeriodForm(timeZone: string, onReturn: () => void) {
  const navigation = useNavigation<{ setParams: (params: object) => void }>();
  const { from, to } = useLocalSearchParams<{ from?: string; to?: string }>();
  const [form, setForm] = useState(() => initialArchivePeriod({ from, to }, timeZone));
  const [problem, setProblem] = useState<ArchivePeriodProblem>();
  const hasReturned = from !== undefined || to !== undefined;
  useEffect(() => {
    if (!hasReturned) return;
    navigation.setParams({ from: undefined, to: undefined });
    onReturn();
  }, [hasReturned, navigation, onReturn]);
  const change = (days: Partial<ArchivePeriodForm>): void => {
    setProblem(undefined);
    setForm((current) => ({ ...current, ...days }));
  };
  return { change, form, problem, setProblem };
}

/** Offers a new sign-in and tells how it ended. The period stays. */
function SignInAgain({
{% if context.pwa and not context.web %}  form,
{% endif %}  onSignedIn,
  texts: { t },
}: {
{% if context.pwa and not context.web %}  readonly form: ArchivePeriodForm;
{% endif %}  readonly onSignedIn: () => void;
  readonly texts: ActivityTexts;
}): ReactElement {
  const styles = usePermissionStyles();
  const { signIn } = useAuth();
  const { mode } = useTheme();
  const { run, state } = useAsyncAction(async () => {
{% if context.pwa and not context.web %}    rememberSignInReturn(`/settings/activity?${new URLSearchParams({ ...form }).toString()}`);
{% endif %}    const outcome = await signIn(mode, 'login', { freshLogin: true });
    if (outcome?.status === 'success') onSignedIn();
    return outcome?.status;
  });
  const hasStopped =
    state.status === 'done' && state.value !== 'success' && state.value !== 'redirecting';
  return (
    <>
      <Notice text={hasStopped ? t('archive.signInFailed') : undefined} tone="error" />
      <View style={styles.actions}>
        <ActionButton label={t('archive.signIn')} onPress={run} secondary />
      </View>
    </>
  );
}

function progressKey({ asked, asking }: ArchiveRequests, signedIn: boolean): string | undefined {
  if (asking) return 'archive.asking';
  if (asked) return 'archive.asked';
  return signedIn ? 'archive.signedIn' : undefined;
}

/** Asks for the entries of a period. */
export function ArchiveForm({
  archive,
  onReturn,
  texts,
  timeZone,
}: {
  readonly archive: ArchiveRequests;
  /** Runs when the person comes back from a new sign-in. Must not change between renders. */
  readonly onReturn: () => void;
  readonly texts: ActivityTexts;
  readonly timeZone: string;
}): ReactElement {
  const { t } = texts;
  const { ask, failure, reset } = archive;
  const styles = usePermissionStyles();
  const { change, form, problem, setProblem } = usePeriodForm(timeZone, onReturn);
  const [signedIn, setSignedIn] = useState(false);
  const from = useRef<TextInput>(null);
  const to = useRef<TextInput>(null);
  const submit = (): void => {
    const plan = planArchivePeriod(form, timeZone);
    if (plan.status === 'ready') {
      setSignedIn(false);
      ask(plan.period);
      return;
    }
    setProblem(plan.problem);
    (plan.problem.field === 'from' ? from : to).current?.focus();
  };
  const errorOf = (field: ArchivePeriodProblem['field']): string | undefined =>
    problem?.field === field ? t(`archive.problem.${problem.code}`) : undefined;
  const progress = progressKey(archive, signedIn);

  return (
    <View style={styles.field}>
      <TextField
        error={errorOf('from')}
        help={t('archive.help')}
        inputRef={from}
        label={t('archive.from')}
        onChange={(value) => {
          change({ from: value });
        }}
        value={form.from}
      />
      <KeyboardGroup style={styles.field}>
        <TextField
          error={errorOf('to')}
          help={t('archive.help')}
          inputRef={to}
          label={t('archive.to')}
          onChange={(value) => {
            change({ to: value });
          }}
          value={form.to}
        />
        <View style={styles.actions}>
          <ActionButton label={t('archive.ask')} onPress={submit} />
        </View>
      </KeyboardGroup>
      <Notice text={progress === undefined ? undefined : t(progress)} tone="muted" />
      <Notice
        text={failure === undefined ? undefined : texts.archiveFailure(failure)}
        tone="error"
      />
      {failure?.code === 'sign_in_again' ? (
        <SignInAgain
{% if context.pwa and not context.web %}          form={form}
{% endif %}          onSignedIn={() => {
            reset();
            setSignedIn(true);
          }}
          texts={texts}
        />
      ) : null}
    </View>
  );
}
