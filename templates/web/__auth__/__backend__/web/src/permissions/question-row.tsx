import type { ReactElement, ReactNode } from 'react';
import { pendingActionState, type PendingAction } from '@baukit/api-runtime/pending-actions';

import { fillText } from '../fill-text';
import { permissionLabel } from './permission-labels';
import { QUESTION_LABELS } from './question-labels';
import { formatTime, useTexts, type Texts } from './texts';

/** What the action does, or `undefined` for a kind that this version does not know. */
export function questionLabel({ language }: Texts, kind: string): string | undefined {
  return QUESTION_LABELS[kind]?.[language];
}

/** The name of a question for a button and for the status line. */
export function questionName(texts: Texts, { kind, target }: PendingAction): string {
  const label = questionLabel(texts, kind) ?? texts.copy.questions.unknownKind;
  return target?.name === undefined ? label : `${label}, "${target.name}"`;
}

function Answer({ action }: { readonly action: PendingAction }): ReactElement {
  const { questions } = useTexts().copy;
  const { decidedAt, expiresAt, refusedSend } = action;
  const state = pendingActionState(action);
  const time = formatTime(state === 'pending' ? expiresAt : (decidedAt ?? expiresAt));
  return (
    <>
      <p>{fillText(questions.state[state], { time })}</p>
      {refusedSend === undefined ? null : (
        <p>{fillText(questions.notSent, { time: formatTime(refusedSend.at) })}</p>
      )}
    </>
  );
}

function Target({ action }: { readonly action: PendingAction }): ReactElement {
  const { questions } = useTexts().copy;
  const { outdated = false, target } = action;
  return (
    <>
      {target?.name === undefined ? null : <blockquote>{target.name}</blockquote>}
      {outdated ? (
        <p>{target?.name === undefined ? questions.targetGone : questions.targetChanged}</p>
      ) : null}
    </>
  );
}

/** One question: what, who asked, until when it waits or how it ended, and its buttons. */
export function QuestionRow({
  action,
  asker,
  children,
}: {
  readonly action: PendingAction;
  readonly asker: string | undefined;
  readonly children: ReactNode;
}): ReactElement {
  const texts = useTexts();
  const { copy, language } = texts;
  const { questions } = copy;
  const isWaiting = pendingActionState(action) === 'pending';
  const label = questionLabel(texts, action.kind);
  const unnamed = action.via === 'api_token' ? questions.someToken : questions.someAgent;
  return (
    <li className="credential">
      <h3>{label ?? questions.unknownKind}</h3>
      {label === undefined ? (
        <ul>
          {action.permissions.map((scope) => (
            <li key={scope}>{permissionLabel(language, scope)}</li>
          ))}
        </ul>
      ) : null}
      {isWaiting ? <Target action={action} /> : null}
      <p className="muted credential-detail">
        {fillText(questions.asked, {
          name: asker ?? unnamed,
          time: formatTime(action.createdAt),
        })}
      </p>
      <Answer action={action} />
      {isWaiting ? <div className="actions">{children}</div> : null}
    </li>
  );
}
