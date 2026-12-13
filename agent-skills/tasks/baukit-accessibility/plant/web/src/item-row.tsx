import { useState, type ReactElement } from 'react';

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
  return (
    <li className="item">
      <input
        value={draft}
        style={{ borderColor: invalid ? 'red' : 'gray' }}
        onChange={(event) => {
          setDraft(event.target.value);
        }}
      />
      <div
        className="action"
        onClick={() => {
          setInvalid(!onRename(draft));
        }}
      >
        Save
      </div>
      <div className="action" onClick={onDelete}>
        ×
      </div>
    </li>
  );
}
