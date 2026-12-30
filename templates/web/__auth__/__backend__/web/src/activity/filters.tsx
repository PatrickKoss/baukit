import { useId, type ReactElement } from 'react';
import {
  ACTIVITY_PERIODS,
  type ActivityCredential,
  type ActivityForm,
  type ActivityPlan,
} from '@baukit/api-runtime/activity';

import { LoadFailure } from '../app-panels';
import { fillText } from '../fill-text';
import type { AccountLoad } from '../permissions/use-account-load';
import { ACTIVITY_KINDS } from './action-labels';
import type { ActivityCopy } from './copy';

const ALL = 'all';
const SESSION = 'session';

interface Choice {
  readonly value: string;
  readonly label: string;
}

function SelectField({
  label,
  choices,
  selected,
  onChoose,
}: {
  readonly label: string;
  readonly choices: readonly Choice[];
  readonly selected: string;
  readonly onChoose: (value: string) => void;
}): ReactElement {
  const id = useId();
  return (
    <div className="activity-field">
      <label htmlFor={id}>{label}</label>
      <select
        id={id}
        onChange={(event) => {
          onChoose(event.target.value);
        }}
        value={selected}
      >
        {choices.map(({ value, label: text }) => (
          <option key={value} value={value}>
            {text}
          </option>
        ))}
      </select>
    </div>
  );
}

function doneByOf(value: string): ActivityForm['doneBy'] {
  if (value === ALL) return undefined;
  return value === SESSION ? { kind: 'session' } : { kind: 'credential', id: value };
}

function doneByChoices(
  { filters }: ActivityCopy,
  credentials: readonly ActivityCredential[],
): readonly Choice[] {
  return [
    { value: ALL, label: filters.anyone },
    { value: SESSION, label: filters.me },
    ...credentials.map(({ id, name, active }) => ({
      value: id,
      label: active ? name : fillText(filters.inactive, { name }),
    })),
  ];
}

/** How the page read the typed text. */
function matchText({ match }: ActivityCopy, plan: ActivityPlan): string {
  if (plan.status === 'too_many_actions') return match.tooMany;
  if (plan.status === 'several_credentials') {
    const names = [...new Set(plan.credentials.map(({ name }) => name))].join(', ');
    return fillText(match.several, { names });
  }
  if (plan.status !== 'ready' || plan.match === undefined) return '';
  return plan.match.kind === 'credential'
    ? fillText(match.credential, { names: plan.match.credential.name })
    : fillText(match.actions, { names: plan.match.actions.map(({ label }) => label).join(', ') });
}

export function Filters({
  copy,
  credentials,
  form,
  onChange,
  plan,
}: {
  readonly copy: ActivityCopy;
  readonly credentials: AccountLoad<readonly ActivityCredential[]>;
  readonly form: ActivityForm;
  readonly onChange: (change: Partial<ActivityForm>) => void;
  readonly plan: ActivityPlan;
}): ReactElement {
  const { filters, kinds, periods } = copy;
  const { doneBy } = form;
  const id = useId();
  return (
    <section aria-labelledby={`${id}-title`} className="panel">
      <h2 id={`${id}-title`}>{filters.title}</h2>
      <p className="muted">{filters.hint}</p>
      <div className="activity-field">
        <label htmlFor={`${id}-text`}>{filters.text}</label>
        <input
          aria-describedby={`${id}-help`}
          autoComplete="off"
          id={`${id}-text`}
          onChange={(event) => {
            onChange({ text: event.target.value });
          }}
          type="search"
          value={form.text}
        />
        <p className="field-help" id={`${id}-help`}>
          {filters.textHelp}
        </p>
      </div>
      <p role="status">{matchText(copy, plan)}</p>
      <div className="activity-choices">
        <SelectField
          choices={ACTIVITY_PERIODS.map((period) => ({
            value: String(period),
            label: periods[period],
          }))}
          label={filters.period}
          onChoose={(value) => {
            onChange({ period: ACTIVITY_PERIODS.find((each) => String(each) === value) ?? 'all' });
          }}
          selected={String(form.period)}
        />
        <SelectField
          choices={[
            { value: ALL, label: filters.allKinds },
            ...ACTIVITY_KINDS.map((kind) => ({ value: kind, label: kinds[kind] })),
          ]}
          label={filters.kind}
          onChoose={(kind) => {
            onChange({ kind: kind === ALL ? undefined : kind });
          }}
          selected={form.kind ?? ALL}
        />
        <SelectField
          choices={doneByChoices(copy, credentials.latest ?? [])}
          label={filters.doneBy}
          onChoose={(value) => {
            onChange({ doneBy: doneByOf(value) });
          }}
          selected={doneBy?.kind === 'credential' ? doneBy.id : (doneBy?.kind ?? ALL)}
        />
      </div>
      {credentials.state.status === 'failed' ? (
        <LoadFailure onRetry={credentials.retry}>{filters.credentialsFailed}</LoadFailure>
      ) : null}
    </section>
  );
}
