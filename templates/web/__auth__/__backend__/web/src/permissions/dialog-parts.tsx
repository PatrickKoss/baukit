import { useId, useRef, type ReactElement } from 'react';

import { AccessibleDialog } from '../accessible-dialog';
import { failureText, useTexts, type SectionFailure } from './texts';

/** What a dialog needs to know about the change it asks for. */
export interface DialogState {
  readonly saving: boolean;
  readonly failure: SectionFailure | undefined;
  readonly onClose: () => void;
}

export function FailureText({
  failure,
}: {
  readonly failure: SectionFailure | undefined;
}): ReactElement | null {
  const texts = useTexts();
  if (failure === undefined) return null;
  return (
    <p className="error" role="alert">
      {failureText(texts, failure)}
    </p>
  );
}

/** The end of a form in a dialog: how the change goes, and the two buttons. */
export function DialogEnd({
  saving,
  failure,
  onClose,
  submit,
}: DialogState & { readonly submit: string }): ReactElement {
  const { copy } = useTexts();
  return (
    <>
      <FailureText failure={failure} />
      <p className="muted" role="status">
        {saving ? copy.saving : ''}
      </p>
      <div className="actions dialog-actions">
        <button className="action secondary" onClick={onClose} type="button">
          {copy.cancel}
        </button>
        <button className="action" type="submit">
          {submit}
        </button>
      </div>
    </>
  );
}

export function ConfirmDialog({
  title,
  text,
  confirm,
  onConfirm,
  saving,
  failure,
  onClose,
}: DialogState & {
  readonly title: string;
  readonly text: string;
  readonly confirm: string;
  readonly onConfirm: () => void;
}): ReactElement {
  const { copy } = useTexts();
  const cancel = useRef<HTMLButtonElement>(null);
  const textId = useId();
  return (
    <AccessibleDialog initialFocusRef={cancel} onClose={onClose} open title={title}>
      <p id={textId}>{text}</p>
      <FailureText failure={failure} />
      <p className="muted" role="status">
        {saving ? copy.saving : ''}
      </p>
      <div className="actions dialog-actions">
        <button
          aria-describedby={textId}
          className="action secondary"
          onClick={onClose}
          ref={cancel}
          type="button"
        >
          {copy.cancel}
        </button>
        <button className="action" onClick={onConfirm} type="button">
          {confirm}
        </button>
      </div>
    </AccessibleDialog>
  );
}
