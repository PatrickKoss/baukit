import { useEffect, useRef, useState, type ReactElement, type RefObject } from 'react';
import { Text, View, type TextInput } from 'react-native';
import { focusAccessibilityElement } from '@baukit/a11y-core';
import {
  isChoiceFull,
  MAX_CHOSEN_OBJECTS,
  withObject,
  type ObjectChoice,
  type SelectableObject,
} from '@baukit/api-runtime/permissions';

import { ActionButton } from '../action-button';
import { useSettledText } from '../activity/use-settled-text';
import { LoadFailure } from './credential-list';
import { CheckRow, TextField } from './form-fields';
import { Notice } from './notice';
import { useObjectTexts, type ObjectTexts } from './object-texts';
import { usePermissionStyles } from './styles';
import { useObjectList, type ObjectList, type ObjectName, type ObjectNames } from './use-objects';

function nameText(t: ObjectTexts['t'], name: ObjectName): string {
  if (name.status !== 'known') {
    return t(name.status === 'loading' ? 'loadingName' : 'unknownName');
  }
  if (name.name === undefined) return t('gone');
  return name.name === '' ? t('unnamed') : name.name;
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
  const { t, count } = useObjectTexts();
  const styles = usePermissionStyles();
  const heading = useRef<Text>(null);
  return (
    <>
      <Text accessibilityRole="header" aria-level={3} ref={heading} style={styles.label}>
        {count(type, ids.length)}
      </Text>
      {names.failed ? <LoadFailure onRetry={names.retry} text={t('namesFailed')} /> : null}
      {ids.map((id) => {
        const name = nameText(t, names.nameOf(id));
        const spoken = { label: `${t('remove')}: ${name}`, hint: t('removeHint') };
        return (
          <View key={id} style={styles.chosen} testID={`chosen-${id}`}>
            <Text style={styles.checkText}>{name}</Text>
            <ActionButton
              label={t('remove')}
              onPress={() => {
                onRemove(id);
                focusAccessibilityElement(heading);
              }}
              secondary
              spoken={spoken}
            />
          </View>
        );
      })}
    </>
  );
}

function ListEnd({
  list: { failed, hasMore, load, loading, objects = [] },
  emptyText,
}: {
  readonly list: ObjectList;
  readonly emptyText: string;
}): ReactElement | null {
  const { t } = useObjectTexts();
  const styles = usePermissionStyles();
  if (failed) return <LoadFailure onRetry={load} text={t('listFailed')} />;
  if (loading) return <Notice text={t('loading')} tone="muted" />;
  if (hasMore) {
    return (
      <View style={styles.actions}>
        <ActionButton label={t('more')} onPress={load} secondary />
      </View>
    );
  }
  return objects.length === 0 ? <Notice text={emptyText} tone="muted" /> : null;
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
  const { t, ofType } = useObjectTexts();
  const styles = usePermissionStyles();
  const list = useObjectList(type, search);
  const { objects = [], shownBefore } = list;
  const added = shownBefore === undefined ? undefined : objects[shownBefore]?.id;
  const firstAdded = useRef<View>(null);
  const heading = useRef<Text>(null);
  useEffect(() => {
    if (shownBefore === undefined) return;
    if (firstAdded.current === null) focusAccessibilityElement(heading);
    else focusAccessibilityElement(firstAdded);
  }, [shownBefore]);
  const isFull = isChoiceFull(choice);
  return (
    <>
      <Text accessibilityRole="header" aria-level={3} ref={heading} style={styles.label}>
        {ofType(type, 'results')}
      </Text>
      {objects.map((object) => {
        const chosen = choice.ids.includes(object.id);
        return (
          <CheckRow
            checked={chosen}
            disabled={isFull && !chosen}
            key={object.id}
            label={object.name === '' ? t('unnamed') : object.name}
            onChange={(checked) => {
              onToggle(object, checked);
            }}
            rowRef={object.id === added ? firstAdded : undefined}
          />
        );
      })}
      <ListEnd emptyText={search === '' ? ofType(type, 'none') : t('noMatch')} list={list} />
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
  searchRef,
}: {
  readonly type: string;
  readonly choice: ObjectChoice;
  readonly names: ObjectNames;
  readonly onChange: (choice: ObjectChoice) => void;
  readonly error: string | undefined;
  readonly searchRef: RefObject<TextInput | null> | undefined;
}): ReactElement {
  const { t, ofType } = useObjectTexts();
  const styles = usePermissionStyles();
  const ownRef = useRef<TextInput>(null);
  const [text, setText] = useState('');
  const search = useSettledText(text.trim());
  return (
    <>
      <Text style={styles.muted}>{ofType(type, 'help')}</Text>
      <ChosenObjects
        ids={choice.ids}
        names={names}
        onRemove={(id) => {
          onChange(withObject(choice, id, false));
        }}
        type={type}
      />
      <Notice
        text={isChoiceFull(choice) ? t('full', { max: MAX_CHOSEN_OBJECTS }) : undefined}
        tone="muted"
      />
      <TextField
        error={error}
        help={t('searchHelp')}
        inputRef={searchRef ?? ownRef}
        label={ofType(type, 'search')}
        onChange={setText}
        value={text}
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
    </>
  );
}
