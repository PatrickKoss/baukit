import { useId, type ReactElement, type RefObject } from 'react';

import { validationAccessibilityProps } from './validation';
import { ValidationError } from './validation-error';

interface TextFieldProps {
  readonly label: string;
  readonly help: string;
  readonly inputRef: RefObject<HTMLInputElement | null>;
  readonly value: string;
  readonly onChange: (value: string) => void;
  readonly error: string | undefined;
  readonly autoComplete?: 'off';
  readonly inputMode?: 'numeric';
  readonly type?: 'date';
}

/** A labelled text input that links its help text and its error for screen readers. */
export function TextField({
  label,
  help,
  inputRef,
  value,
  onChange,
  error,
  autoComplete,
  inputMode,
  type,
}: TextFieldProps): ReactElement {
  const id = useId();
  return (
    <>
      <label htmlFor={id}>{label}</label>
      <input
        autoComplete={autoComplete}
        id={id}
        inputMode={inputMode}
        ref={inputRef}
        type={type}
        value={value}
        onChange={(event) => {
          onChange(event.currentTarget.value);
        }}
        {...validationAccessibilityProps({
          describedBy: `${id}-help`,
          error,
          errorId: `${id}-error`,
        })}
      />
      <p className="field-help" id={`${id}-help`}>
        {help}
      </p>
      <ValidationError error={error} id={`${id}-error`} />
    </>
  );
}
