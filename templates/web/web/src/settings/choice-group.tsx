{% raw -%}
import { useId, type ReactElement } from 'react';

export interface Choice<T extends string> {
  readonly value: T;
  readonly label: string;
  /** Shown as a colored dot before the label. */
  readonly color?: string;
}

/** A list of choices that applies on selection, without a save button. */
export function ChoiceGroup<T extends string>({
  label,
  choices,
  selected,
  onSelect,
}: {
  readonly label: string;
  readonly choices: readonly Choice<T>[];
  readonly selected: string;
  readonly onSelect: (value: T) => void;
}): ReactElement {
  const name = useId();
  return (
    <fieldset className="choice-group">
      <legend>{label}</legend>
      {choices.map((choice) => (
        <label className="choice" key={choice.value}>
          <input
            checked={choice.value === selected}
            name={name}
            onChange={() => {
              onSelect(choice.value);
            }}
            type="radio"
          />
          {choice.color === undefined ? null : (
            <span aria-hidden="true" className="swatch" style={{ backgroundColor: choice.color }} />
          )}
          <span>{choice.label}</span>
        </label>
      ))}
    </fieldset>
  );
}
{% endraw -%}
