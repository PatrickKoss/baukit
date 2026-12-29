import { useId, type ReactElement } from 'react';
import {
  askFirstChoices,
  type AgentGrant,
  type AskFirstChoices,
  type GrantForm,
  type Permission,
} from '@baukit/api-runtime/permissions';

import { fillText } from '../fill-text';
import { permissionLabel } from './permission-labels';
import { useTexts } from './texts';

/** Which of the allowed permissions wait for the user before each use. Nothing when none can. */
export function AskFirstFields({
  known,
  credential,
  form,
  onChange,
}: {
  readonly known: readonly Permission[];
  /** The grant that the form changes. */
  readonly credential?: AgentGrant;
  readonly form: Pick<GrantForm, 'permissions' | 'objects' | 'askFirst'>;
  readonly onChange: (askFirst: AskFirstChoices) => void;
}): ReactElement | null {
  const {
    copy: { askFirst: texts },
    language,
  } = useTexts();
  const helpId = useId();
  const choices = askFirstChoices(known, form, credential);
  if (choices.length === 0) return null;
  return (
    <fieldset aria-describedby={helpId} className="permission-group">
      <legend>{texts.title}</legend>
      <p className="field-help" id={helpId}>
        {credential === undefined ? `${texts.help} ${texts.tokenHelp}` : texts.help}
      </p>
      {choices.map(({ scope, asks }) => (
        <label className="permission" key={scope}>
          <input
            checked={asks}
            onChange={(event) => {
              onChange({ ...form.askFirst, [scope]: event.currentTarget.checked });
            }}
            type="checkbox"
          />
          <span>{fillText(texts.choice, { permission: permissionLabel(language, scope) })}</span>
        </label>
      ))}
    </fieldset>
  );
}
