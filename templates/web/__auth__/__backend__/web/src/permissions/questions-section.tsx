{% raw %}import { useMemo, useRef, type ReactElement } from 'react';
import {
  askedBy,
  pendingActionFailure,
  shownPendingActions,
  type PendingAction,
} from '@baukit/api-runtime/pending-actions';
import type { AgentGrant, ApiToken } from '@baukit/api-runtime/permissions';

import { fillText } from '../fill-text';
import { pendingActionsClient } from './client';
import { CredentialSection, RowButton } from './credential-list';
import { ConfirmDialog } from './dialog-parts';
import { QuestionRow } from './question-row';
import { questionLabel, questionName } from './question-texts';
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
  const { questions } = texts.copy;
  const load = useAccountLoad(pendingActionsClient.list);
  const { latest } = load;
  const shown = useMemo(
    () => (latest === undefined ? undefined : shownPendingActions(latest)),
    [latest],
  );
  const heading = useRef<HTMLHeadingElement>(null);
  const section = useSection<PendingAction>(load.reload, heading);
  const { close, dialog, failure, open, run, saving } = section;
  const answer = (verb: 'approve' | 'reject', action: PendingAction): void => {
    run(
      () => pendingActionsClient[verb](action.id),
      () => fillText(questions.answered[verb], { what: questionName(texts, action) }),
      pendingActionFailure,
    );
  };
  return (
    <>
      <CredentialSection
        empty={questions.empty}
        failed={questions.loadFailed}
        heading={heading}
        id="questions-title"
        load={{ ...load, latest: shown }}
        loading={questions.loading}
        row={(action) => (
          <QuestionRow
            action={action}
            asker={askedBy(action, tokens, agents)}
            key={action.id}
          >
            {action.outdated === true || questionLabel(texts, action.kind) === undefined ? null : (
              <RowButton
                name={questionName(texts, action)}
                onClick={() => {
                  open(action);
                }}
                text={questions.approve}
              />
            )}
            <RowButton
              name={questionName(texts, action)}
              onClick={() => {
                answer('reject', action);
              }}
              text={questions.reject}
            />
          </QuestionRow>
        )}
        section={section}
        text={questions.text}
        title={questions.title}
      />
      {dialog === undefined ? null : (
        <ConfirmDialog
          confirm={questions.approve}
          failure={failure}
          onClose={close}
          onConfirm={() => {
            answer('approve', dialog);
          }}
          saving={saving}
          text={fillText(questions.confirmText, { what: questionName(texts, dialog) })}
          title={questions.confirmTitle}
        />
      )}
    </>
  );
}{% endraw %}
