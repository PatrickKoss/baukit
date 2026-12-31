import { useRef, useState, type ReactElement } from 'react';
import { Text, View, type TextInput } from 'react-native';
import {
  ACTIVITY_PERIODS,
  type ActivityCredential,
  type ActivityForm,
  type ActivityPlan,
} from '@baukit/api-runtime/activity';

import { ActionButton } from '../action-button';
import { LoadFailure } from '../permissions/credential-list';
import { TextField } from '../permissions/form-fields';
import { Notice } from '../permissions/notice';
import { usePermissionStyles } from '../permissions/styles';
import type { AccountLoad } from '../permissions/use-account-load';
import { RadioField } from '../settings/choice-group';
import { ACTIVITY_KINDS } from './action-labels';
import type { ActivityTexts } from './texts';

const ALL = 'all';
const SESSION = 'session';

interface FilterProps {
  readonly form: ActivityForm;
  readonly onChange: (change: Partial<ActivityForm>) => void;
  readonly texts: ActivityTexts;
}

function PeriodField({ form, onChange, texts: { t } }: FilterProps): ReactElement {
  return (
    <RadioField
      choices={ACTIVITY_PERIODS.map((period) => ({
        value: String(period),
        label: t(`periods.${String(period)}`),
      }))}
      error={undefined}
      hint={t('filters.hint')}
      label={t('filters.period')}
      onChoose={(value) => {
        const period = ACTIVITY_PERIODS.find((each) => String(each) === value);
        onChange({ period: period ?? 'all' });
      }}
      selected={String(form.period)}
    />
  );
}

function KindField({ form, onChange, texts: { t } }: FilterProps): ReactElement {
  const kinds = ACTIVITY_KINDS.map((kind) => ({ value: kind, label: t(`kinds.${kind}`) }));
  return (
    <RadioField
      choices={[{ value: ALL, label: t('filters.allKinds') }, ...kinds]}
      error={undefined}
      hint={t('filters.hint')}
      label={t('filters.kind')}
      onChoose={(value) => {
        onChange({ kind: value === ALL ? undefined : value });
      }}
      selected={form.kind ?? ALL}
    />
  );
}

function doneByOf(value: string): ActivityForm['doneBy'] {
  if (value === ALL) return undefined;
  return value === SESSION ? { kind: 'session' } : { kind: 'credential', id: value };
}

function DoneByField({
  form: { doneBy },
  onChange,
  texts: { t },
  credentials,
}: FilterProps & { readonly credentials: readonly ActivityCredential[] }): ReactElement {
  const named = credentials.map(({ id, name, active }) => ({
    value: id,
    label: active ? name : t('filters.inactive', { name }),
  }));
  return (
    <RadioField
      choices={[
        { value: ALL, label: t('filters.anyone') },
        { value: SESSION, label: t('filters.me') },
        ...named,
      ]}
      error={undefined}
      hint={t('filters.hint')}
      label={t('filters.doneBy')}
      onChoose={(value) => {
        onChange({ doneBy: doneByOf(value) });
      }}
      selected={doneBy?.kind === 'credential' ? doneBy.id : (doneBy?.kind ?? ALL)}
    />
  );
}

/** How the page read the typed text. */
function matchText(plan: ActivityPlan, t: ActivityTexts['t']): string | undefined {
  if (plan.status === 'too_many_actions') return t('match.tooMany');
  if (plan.status === 'several_credentials') {
    const names = [...new Set(plan.credentials.map(({ name }) => name))].join(', ');
    return t('match.several', { names });
  }
  if (plan.status !== 'ready' || plan.match === undefined) return undefined;
  return plan.match.kind === 'credential'
    ? t('match.credential', { names: plan.match.credential.name })
    : t('match.actions', { names: plan.match.actions.map(({ label }) => label).join(', ') });
}

function shownLabel({ period, kind, doneBy }: ActivityForm, t: ActivityTexts['t']): string {
  const count = [period !== 'all', kind !== undefined, doneBy !== undefined].filter(Boolean).length;
  return count === 0 ? t('filters.show') : t('filters.showActive', { count });
}

/** The search field, and the choices behind a button so that the entries stay near the top. */
export function Filters({
  credentials,
  plan,
  ...filter
}: FilterProps & {
  readonly credentials: AccountLoad<readonly ActivityCredential[]>;
  readonly plan: ActivityPlan;
}): ReactElement {
  const { form, onChange, texts } = filter;
  const { t } = texts;
  const styles = usePermissionStyles();
  const input = useRef<TextInput>(null);
  const [isOpen, setIsOpen] = useState(false);
  const mustChoose = plan.status === 'several_credentials';
  return (
    <View style={styles.section}>
      <Text accessibilityRole="header" aria-level={2} style={styles.sectionTitle}>
        {t('filters.title')}
      </Text>
      <TextField
        error={undefined}
        help={t('filters.textHelp')}
        inputRef={input}
        label={t('filters.text')}
        onChange={(text) => {
          onChange({ text });
        }}
        value={form.text}
      />
      <Notice text={matchText(plan, t)} tone="muted" />
      {mustChoose ? null : (
        <View style={styles.actions}>
          <ActionButton
            label={isOpen ? t('filters.hide') : shownLabel(form, t)}
            onPress={() => {
              setIsOpen(!isOpen);
            }}
            secondary
          />
        </View>
      )}
      {isOpen ? (
        <>
          <PeriodField {...filter} />
          <KindField {...filter} />
        </>
      ) : null}
      {isOpen || mustChoose ? (
        <DoneByField
          {...filter}
          credentials={credentials.latest ?? []}
          onChange={(change) => {
            setIsOpen(true);
            onChange(change);
          }}
        />
      ) : null}
      {credentials.state.status === 'failed' ? (
        <LoadFailure onRetry={credentials.retry} text={t('filters.credentialsFailed')} />
      ) : null}
    </View>
  );
}
