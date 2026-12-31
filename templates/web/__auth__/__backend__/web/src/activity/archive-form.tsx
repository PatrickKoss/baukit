import { useEffect, useRef, useState, type ReactElement, type SyntheticEvent } from 'react';
import {
  initialArchivePeriod,
  planArchivePeriod,
  type ArchivePeriodForm,
  type ArchivePeriodProblem,
} from '@baukit/api-runtime/activity';

import type { AuthSession } from '../auth-session';
import { TextField } from '../text-field';
import { focusFirstInvalid } from '../validation';
import { archiveFailureText, type ActivityTexts } from './texts';
import type { ArchiveRequests } from './use-archive';

function addressPeriod(): { readonly from?: string; readonly to?: string } {
  const { from, to } = Object.fromEntries(new URLSearchParams(window.location.search));
  return from === undefined || to === undefined ? {} : { from, to };
}

/** The period, which a sign-in brings back in the address. It leaves the address, so no other account sees it. */
function usePeriodForm(timeZone: string, onReturn: () => void) {
  const [returned] = useState(addressPeriod);
  const [form, setForm] = useState(() => initialArchivePeriod(returned, timeZone));
  const hasReturned = returned.from !== undefined;
  useEffect(() => {
    if (!hasReturned) return;
    window.history.replaceState(null, '', window.location.pathname);
    onReturn();
  }, [hasReturned, onReturn]);
  return { form, setForm };
}

function progressText({ asked, asking }: ArchiveRequests, copy: ActivityTexts['copy']): string {
  if (asking) return copy.archive.asking;
  return asked ? copy.archive.asked : '';
}

/** How the last request ended. */
function Outcome({
  archive,
  onSignInAgain,
  texts,
}: {
  readonly archive: ArchiveRequests;
  readonly onSignInAgain: () => void;
  readonly texts: ActivityTexts;
}): ReactElement {
  const { failure } = archive;
  return (
    <>
      <p className="muted" role="status">
        {progressText(archive, texts.copy)}
      </p>
      {failure === undefined ? null : (
        <p className="error" role="alert">
          {archiveFailureText(texts, failure)}
        </p>
      )}
      {failure?.code === 'sign_in_again' ? (
        <button className="action secondary" onClick={onSignInAgain} type="button">
          {texts.copy.archive.signIn}
        </button>
      ) : null}
    </>
  );
}

/** Asks for the entries of a period. */
export function ArchiveForm({
  archive,
  onReturn,
  signIn,
  texts,
}: {
  readonly archive: ArchiveRequests;
  /** Runs when the person comes back from a new sign-in. Must not change between renders. */
  readonly onReturn: () => void;
  readonly signIn: AuthSession['signIn'];
  readonly texts: ActivityTexts;
}): ReactElement {
  const { timeZone } = texts;
  const copy = texts.copy.archive;
  const { form, setForm } = usePeriodForm(timeZone, onReturn);
  const [problem, setProblem] = useState<ArchivePeriodProblem>();
  const from = useRef<HTMLInputElement>(null);
  const to = useRef<HTMLInputElement>(null);
  const change = (days: Partial<ArchivePeriodForm>): void => {
    setProblem(undefined);
    setForm((current) => ({ ...current, ...days }));
  };
  const submit = (event: SyntheticEvent): void => {
    event.preventDefault();
    const plan = planArchivePeriod(form, timeZone);
    if (plan.status === 'ready') {
      archive.ask(plan.period);
      return;
    }
    setProblem(plan.problem);
    focusFirstInvalid([
      { element: from.current, invalid: plan.problem.field === 'from' },
      { element: to.current, invalid: plan.problem.field === 'to' },
    ]);
  };
  const errorOf = (field: ArchivePeriodProblem['field']): string | undefined =>
    problem?.field === field ? copy.problem[problem.code] : undefined;
  const signInAgain = (): void => {
    const returnTo = `/settings/activity?${new URLSearchParams({ ...form }).toString()}` as const;
    void signIn({ freshLogin: true, returnTo });
  };

  return (
    <form noValidate onSubmit={submit}>
      <div className="activity-choices">
        <div className="activity-field">
          <TextField
            error={errorOf('from')}
            help={copy.help}
            inputRef={from}
            label={copy.from}
            onChange={(value) => {
              change({ from: value });
            }}
            type="date"
            value={form.from}
          />
        </div>
        <div className="activity-field">
          <TextField
            error={errorOf('to')}
            help={copy.help}
            inputRef={to}
            label={copy.to}
            onChange={(value) => {
              change({ to: value });
            }}
            type="date"
            value={form.to}
          />
        </div>
      </div>
      <button className="action" type="submit">
        {copy.ask}
      </button>
      <Outcome archive={archive} onSignInAgain={signInAgain} texts={texts} />
    </form>
  );
}
