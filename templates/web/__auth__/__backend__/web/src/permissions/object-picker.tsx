import { useEffect, useId, useRef, useState, type ReactElement, type RefObject } from 'react';
import {
  isChoiceFull,
  MAX_CHOSEN_OBJECTS,
  withObject,
  type ObjectChoice,
  type SelectableObject,
} from '@baukit/api-runtime/permissions';

import { useSettledText } from '../activity/use-settled-text';
import { statusCopy } from '../api-status';
import { LoadFailure } from '../app-panels';
import { fillText } from '../fill-text';
import { validationAccessibilityProps } from '../validation';
import type { ObjectCopy } from './object-copy';
import { countText, typeCopy, useObjectCopy } from './object-texts';
import { useObjectList, type ObjectName, type ObjectNames } from './use-objects';

function nameText(copy: ObjectCopy, name: ObjectName): string {
  if (name.status !== 'known') {
    return name.status === 'loading' ? copy.loadingName : copy.unknownName;
  }
  if (name.name === undefined) return copy.gone;
  return name.name === '' ? copy.unnamed : name.name;
}

/** What is chosen. The count gets the focus when an object goes, because its button is gone then. */
function ChosenObjects({
  type,
  ids,
  names,
  onRemove,
}: {
  readonly type: string;
  readonly ids: readonly string[];
  readonly names: ObjectNames;
  readonly onRemove: (id: string) => void;
}): ReactElement {
  const copy = useObjectCopy();
  const count = useRef<HTMLParagraphElement>(null);
  return (
    <>
      <p className="object-count" ref={count} role="status" tabIndex={-1}>
        {countText(typeCopy(copy, type), ids.length)}
      </p>
      {names.failed ? <LoadFailure onRetry={names.retry}>{copy.namesFailed}</LoadFailure> : null}
      {ids.length === 0 ? null : (
        <ul className="objects">
          {ids.map((id) => {
            const name = nameText(copy, names.nameOf(id));
            return (
              <li className="chosen-object" key={id}>
                <span>{name}</span>
                <button
                  aria-label={`${copy.remove}: ${name}`}
                  className="action secondary"
                  onClick={() => {
                    onRemove(id);
                    count.current?.focus();
                  }}
                  type="button"
                >
                  {copy.remove}
                </button>
              </li>
            );
          })}
        </ul>
      )}
    </>
  );
}

/** The objects of one search. Render another search with another `key`. */
function ObjectResults({
  type,
  search,
  choice,
  onToggle,
}: {
  readonly type: string;
  readonly search: string;
  readonly choice: ObjectChoice;
  readonly onToggle: (object: SelectableObject, chosen: boolean) => void;
}): ReactElement {
  const copy = useObjectCopy();
  const texts = typeCopy(copy, type);
  const { failed, hasMore, load, loading, objects = [], shownBefore } = useObjectList(type, search);
  const added = shownBefore === undefined ? undefined : objects[shownBefore]?.id;
  const firstAdded = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLFieldSetElement>(null);
  const isFull = isChoiceFull(choice);
  useEffect(() => {
    if (shownBefore === undefined) return;
    const target = firstAdded.current?.disabled === false ? firstAdded.current : list.current;
    target?.focus();
  }, [shownBefore]);
  const isEmpty = objects.length === 0 && !hasMore;
  const emptyText = search === '' ? texts.none : copy.noMatch;
  return (
    <>
      <fieldset className="permission-group objects" ref={list} tabIndex={-1}>
        <legend>{texts.results}</legend>
        {objects.map((object) => {
          const chosen = choice.ids.includes(object.id);
          return (
            <label className="permission" key={object.id}>
              <input
                checked={chosen}
                disabled={isFull && !chosen}
                onChange={(event) => {
                  onToggle(object, event.currentTarget.checked);
                }}
                ref={object.id === added ? firstAdded : undefined}
                type="checkbox"
              />
              <span>{object.name === '' ? copy.unnamed : object.name}</span>
            </label>
          );
        })}
      </fieldset>
      <p className="muted" role="status">
        {loading ? copy.loading : null}
        {isEmpty ? emptyText : null}
      </p>
      {failed ? (
        <p className="error" role="alert">
          {copy.listFailed}
        </p>
      ) : null}
      {hasMore && (objects.length > 0 || failed) ? (
        <button className="action secondary" onClick={load} type="button">
          {failed ? statusCopy().retry : copy.more}
        </button>
      ) : null}
    </>
  );
}

/** Search the own objects, mark them, and see and remove what is chosen. */
export function ObjectPicker({
  type,
  choice,
  names,
  onChange,
  error,
  errorId,
  searchRef,
}: {
  readonly type: string;
  readonly choice: ObjectChoice;
  readonly names: ObjectNames;
  readonly onChange: (choice: ObjectChoice) => void;
  readonly error: string | undefined;
  readonly errorId: string;
  readonly searchRef: RefObject<HTMLInputElement | null> | undefined;
}): ReactElement {
  const copy = useObjectCopy();
  const texts = typeCopy(copy, type);
  const id = useId();
  const [text, setText] = useState('');
  const search = useSettledText(text.trim());
  return (
    <div className="object-picker">
      <p className="field-help" id={`${id}-help`}>
        {texts.help}
      </p>
      <ChosenObjects
        ids={choice.ids}
        names={names}
        onRemove={(removed) => {
          onChange(withObject(choice, removed, false));
        }}
        type={type}
      />
      <p className="field-help" role="status">
        {isChoiceFull(choice) ? fillText(copy.full, { max: String(MAX_CHOSEN_OBJECTS) }) : ''}
      </p>
      <label htmlFor={id}>{texts.search}</label>
      <input
        autoComplete="off"
        id={id}
        onChange={(event) => {
          setText(event.currentTarget.value);
        }}
        onKeyDown={(event) => {
          if (event.key === 'Enter') event.preventDefault();
        }}
        ref={searchRef}
        type="search"
        value={text}
        {...validationAccessibilityProps({ describedBy: `${id}-help`, error, errorId })}
      />
      <ObjectResults
        choice={choice}
        key={search}
        onToggle={(object, chosen) => {
          names.keep(object);
          onChange(withObject(choice, object.id, chosen));
        }}
        search={search}
        type={type}
      />
    </div>
  );
}
