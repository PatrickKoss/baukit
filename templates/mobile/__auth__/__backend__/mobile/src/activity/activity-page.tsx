import { useMemo, useRef, useState, type ReactElement } from 'react';
import { Text, View } from 'react-native';
import { focusAccessibilityElement } from '@baukit/a11y-core';
import {
  EMPTY_ACTIVITY_FORM,
  hasActivityFilter,
  planActivitySearch,
} from '@baukit/api-runtime/activity';
import { resolvedTimeZone } from '@baukit/localization-core';

import { AccountPage } from '../permissions/account-page';
import { usePermissionStyles } from '../permissions/styles';
import { useAccountLoad } from '../permissions/use-account-load';
import { knownActions } from './action-labels';
import { Archive } from './archive';
import { loadActivityCredentials } from './client';
import { Feed, NoMatch } from './feed';
import { Filters } from './filters';
import { ACTIVITY_PAGE } from './options';
import { useActivityTexts } from './texts';
import { useSettledText } from './use-settled-text';

function AccountActivity(): ReactElement {
  const [timeZone] = useState(resolvedTimeZone);
  const texts = useActivityTexts(timeZone);
  const { language, t } = texts;
  const styles = usePermissionStyles();
  const [form, setForm] = useState(EMPTY_ACTIVITY_FORM);
  const text = useSettledText(form.text);
  const credentials = useAccountLoad(loadActivityCredentials);
  const heading = useRef<Text>(null);
  const named = credentials.latest;
  const plan = useMemo(
    () => planActivitySearch({ ...form, text }, knownActions(language), named ?? []),
    [form, text, language, named],
  );
  const reset = (): void => {
    setForm(EMPTY_ACTIVITY_FORM);
    focusAccessibilityElement(heading);
  };
  const waitsForNames = plan.status === 'no_match' && credentials.state.status === 'running';

  return (
    <>
      <Filters
        credentials={credentials}
        form={form}
        onChange={(change) => {
          setForm((current) => ({ ...current, ...change }));
        }}
        plan={plan}
        texts={texts}
      />
      <View style={styles.section}>
        <Text accessibilityRole="header" aria-level={2} ref={heading} style={styles.sectionTitle}>
          {t('entries')}
        </Text>
        {waitsForNames ? <Text style={styles.muted}>{t('loading')}</Text> : null}
        {plan.status === 'no_match' && !waitsForNames ? (
          <NoMatch onReset={reset} texts={texts} />
        ) : null}
        {plan.status === 'ready' ? (
          <Feed
            isFiltered={hasActivityFilter({ ...form, text })}
            key={JSON.stringify(plan.search)}
            onReset={reset}
            search={plan.search}
            texts={texts}
            timeZone={timeZone}
          />
        ) : null}
      </View>
      {ACTIVITY_PAGE.archive ? <Archive texts={texts} timeZone={timeZone} /> : null}
    </>
  );
}

/** What happened in the account, newest first. Nothing of it is stored on the device. */
export function ActivityPage(): ReactElement {
  const { t } = useActivityTexts(resolvedTimeZone());
  return (
    <AccountPage intro={t('intro')} title={t('title')}>
      <AccountActivity />
    </AccountPage>
  );
}
