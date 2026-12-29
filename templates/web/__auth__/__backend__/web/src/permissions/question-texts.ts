import type { PendingAction } from '@baukit/api-runtime/pending-actions';

import { QUESTION_LABELS } from './question-labels';
import type { Texts } from './texts';

/** What the action does, or `undefined` for a kind that this version does not know. */
export function questionLabel({ language }: Texts, kind: string): string | undefined {
  return QUESTION_LABELS[kind]?.[language];
}

/** The name of a question for a button and for the status line. */
export function questionName(texts: Texts, { kind, target }: PendingAction): string {
  const label = questionLabel(texts, kind) ?? texts.copy.questions.unknownKind;
  return target?.name === undefined ? label : `${label}, "${target.name}"`;
}
