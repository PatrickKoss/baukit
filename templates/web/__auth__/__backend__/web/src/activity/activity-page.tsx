import { useMemo, useRef, useState, type ReactElement } from 'react';
import {
  EMPTY_ACTIVITY_FORM,
  hasActivityFilter,
  planActivitySearch,
} from '@baukit/api-runtime/activity';
import { resolvedTimeZone } from '@baukit/localization-core';

import { useLanguage } from '../localization/language';
import { AccountPage, type AccountPageSession } from '../permissions/account-page';
import { useAccountLoad } from '../permissions/use-account-load';
import { knownActions } from './action-labels';
import { Archive } from './archive';
import { loadActivityCredentials } from './client';
import { activityCopy } from './copy';
import { Feed, NoMatch } from './feed';
import { Filters } from './filters';
import { ACTIVITY_PAGE } from './options';
import { useActivityTexts } from './texts';
import { useSettledText } from './use-settled-text';
import './activity.css';

function AccountActivity({ signIn }: Pick<AccountPageSession, 'signIn'>): ReactElement {
  const [timeZone] = useState(resolvedTimeZone);
  const texts = useActivityTexts(timeZone);
  const { copy, language } = texts;
  const [form, setForm] = useState(EMPTY_ACTIVITY_FORM);
  const text = useSettledText(form.text);
  const credentials = useAccountLoad(loadActivityCredentials);
  const heading = useRef<HTMLHeadingElement>(null);
  const named = credentials.latest;
  const plan = useMemo(
    () => planActivitySearch({ ...form, text }, knownActions(language), named ?? []),
    [form, text, language, named],
  );
  const reset = (): void => {
    setForm(EMPTY_ACTIVITY_FORM);
    heading.current?.focus();
  };
  const waitsForNames = plan.status === 'no_match' && credentials.state.status === 'running';

  return (
    <>
      <Filters
        copy={copy}
        credentials={credentials}
        form={form}
        onChange={(change) => {
          setForm((current) => ({ ...current, ...change }));
        }}
        plan={plan}
      />
      <section aria-labelledby="activity-entries" className="panel">
        <h2 id="activity-entries" ref={heading} tabIndex={-1}>
          {copy.entries}
        </h2>
        {waitsForNames ? (
          <p className="muted" role="status">
            {copy.loading}
          </p>
        ) : null}
        {plan.status === 'no_match' && !waitsForNames ? (
          <NoMatch copy={copy} onReset={reset} />
        ) : null}
        {plan.status === 'ready' ? (
          <Feed
            isFiltered={hasActivityFilter({ ...form, text })}
            key={JSON.stringify(plan.search)}
            onReset={reset}
            search={plan.search}
            texts={texts}
          />
        ) : null}
      </section>
      {ACTIVITY_PAGE.archive ? <Archive signIn={signIn} texts={texts} /> : null}
    </>
  );
}

/** What happened in the account, newest first. Nothing of it is stored in the browser. */
export function ActivityPage({ session }: { readonly session: AccountPageSession }): ReactElement {
  const copy = activityCopy[useLanguage()];
  return (
    <AccountPage copy={copy} session={session}>
      <AccountActivity signIn={session.signIn} />
    </AccountPage>
  );
}
