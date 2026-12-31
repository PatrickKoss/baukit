{% raw %}import { useMemo, type ReactElement } from 'react';
import {
  askedBy,
  pendingActionFailure,
  shownPendingActions,
  type PendingAction,
} from '@baukit/api-runtime/pending-actions';
import type { AgentGrant, ApiToken } from '@baukit/api-runtime/permissions';

import { ActionButton } from '../action-button';
import { pendingActionsClient } from './client';
import { CredentialSection, RowButton } from './credential-list';
import { ConfirmDialog } from './page-dialog';
import { questionName, QuestionRow } from './question-row';
import { useTexts } from './texts';
import { useAccountLoad } from './use-account-load';
import { useSection } from './use-section';

const NO_TOKENS: readonly ApiToken[] = [];
const NO_AGENTS: readonly AgentGrant[] = [];

/** What assistants and API tokens asked the person first, with the buttons to answer. */
export function QuestionsSection({
  tokens = NO_TOKENS,
  agents = NO_AGENTS,
}: {
  readonly tokens: readonly ApiToken[] | undefined;
  readonly agents: readonly AgentGrant[] | undefined;
}): ReactElement {
  const texts = useTexts();
  const { t, question } = texts;
  const load = useAccountLoad(pendingActionsClient.list);
  const { latest } = load;
  const shown = useMemo(
    () => (latest === undefined ? undefined : shownPendingActions(latest)),
    [latest],
  );
  const section = useSection<PendingAction>(load.reload);
  const { close, dialog, failure, open, run, saving } = section;
  const answer = (verb: 'approve' | 'reject', action: PendingAction): void => {
    run(
      () => pendingActionsClient[verb](action.id),
      () => t(`questions.answered.${verb}`, { what: questionName(texts, action) }),
      pendingActionFailure,
    );
  };
  return (
    <>
      <CredentialSection
        empty={t('questions.empty')}
        failed={t('questions.loadFailed')}
        load={{ ...load, latest: shown }}
        loading={t('questions.loading')}
        row={(action) => (
          <QuestionRow action={action} asker={askedBy(action, tokens, agents)} key={action.id}>
            {action.outdated === true || question(action.kind) === undefined ? null : (
              <RowButton
                name={questionName(texts, action)}
                onPress={(opener) => {
                  open(action, opener);
                }}
                text={t('questions.approve')}
              />
            )}
            <ActionButton
              label={t('questions.reject')}
              onPress={() => {
                answer('reject', action);
              }}
              secondary
              spoken={{
                label: `${t('questions.reject')}: ${questionName(texts, action)}`,
                hint: t('questions.rejectHint'),
              }}
            />
          </QuestionRow>
        )}
        section={section}
        text={t('questions.text')}
        title={t('questions.title')}
      />
      {dialog === undefined ? null : (
        <ConfirmDialog
          confirm={t('questions.approve')}
          failure={failure}
          onClose={close}
          onConfirm={() => {
            answer('approve', dialog.request);
          }}
          opener={dialog.opener}
          saving={saving}
          text={t('questions.confirmText', { what: questionName(texts, dialog.request) })}
          title={t('questions.confirmTitle')}
        />
      )}
    </>
  );
}{% endraw %}
