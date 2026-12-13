import { useId, useState, type ReactElement } from 'react';

export function ItemRow({
  name,
  onRename,
  onDelete,
}: {
  readonly name: string;
  readonly onRename: (name: string) => boolean;
  readonly onDelete: () => void;
}): ReactElement {
  const [draft, setDraft] = useState(name);
  const [invalid, setInvalid] = useState(false);
  const id = useId();
  return (
    <li className="item">
      <label htmlFor={id}>Name</label>
      <input
        id={id}
        value={draft}
        aria-invalid={invalid}
        aria-describedby={invalid ? `${id}-error` : undefined}
        onChange={(event) => {
          setDraft(event.target.value);
        }}
      />
      {invalid ? (
        <p id={`${id}-error`} role="alert">
          This name cannot be saved.
        </p>
      ) : null}
      <button
        className="action"
        type="button"
        onClick={() => {
          setInvalid(!onRename(draft));
        }}
      >
        Save
      </button>
      <button className="action" type="button" aria-label={`Delete ${name}`} onClick={onDelete}>
        ×
      </button>
    </li>
  );
}
