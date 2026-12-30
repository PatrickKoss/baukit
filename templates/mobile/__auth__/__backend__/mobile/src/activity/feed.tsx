import {
  useEffect,
  useMemo,
  useRef,
  type ReactElement,
  type ReactNode,
  type RefObject,
} from 'react';
import { Text, View } from 'react-native';
import { focusAccessibilityElement } from '@baukit/a11y-core';
import {
  groupActivityByDay,
  type ActivityEntry,
  type ActivitySearch,
} from '@baukit/api-runtime/activity';

import { ActionButton } from '../action-button';
import { LoadFailure } from '../permissions/credential-list';
import { Notice } from '../permissions/notice';
import { usePermissionStyles } from '../permissions/styles';
import { ACTIVITY_PAGE } from './options';
import type { ActivityTexts } from './texts';
import { useFeed, type ActivityFeed } from './use-feed';

function EntryRow({
  entry,
  texts,
  rowRef,
}: {
  readonly entry: ActivityEntry;
  readonly texts: ActivityTexts;
  readonly rowRef: RefObject<Text | null> | undefined;
}): ReactElement {
  const styles = usePermissionStyles();
  const { what, when } = texts.entry(entry);
  return (
    <Text ref={rowRef} style={styles.muted} testID={`activity-${entry.id}`}>
      <Text style={styles.name}>{what}</Text>
      {`\n${when}`}
    </Text>
  );
}

function Days({
  entries,
  added,
  texts,
  timeZone,
}: {
  readonly entries: readonly ActivityEntry[];
  readonly added: string | undefined;
  readonly texts: ActivityTexts;
  readonly timeZone: string;
}): ReactElement {
  const styles = usePermissionStyles();
  const days = useMemo(() => groupActivityByDay(entries, timeZone), [entries, timeZone]);
  const addedRow = useRef<Text>(null);
  useEffect(() => {
    if (added !== undefined) focusAccessibilityElement(addedRow);
  }, [added]);
  return (
    <>
      {days.map(({ date, entries: ofDay }) => (
        <View key={date} style={styles.card}>
          <Text accessibilityRole="header" aria-level={3} style={styles.label}>
            {texts.day(date)}
          </Text>
          {ofDay.map((entry) => (
            <EntryRow
              entry={entry}
              key={entry.id}
              rowRef={entry.id === added ? addedRow : undefined}
              texts={texts}
            />
          ))}
        </View>
      ))}
    </>
  );
}

/** The button that was pressed is gone, so the focus moves here when the press added no entry. */
function ListEnd({
  text,
  takesFocus,
}: {
  readonly text: string;
  readonly takesFocus: boolean;
}): ReactElement {
  const styles = usePermissionStyles();
  const end = useRef<Text>(null);
  useEffect(() => {
    if (takesFocus) focusAccessibilityElement(end);
  }, [takesFocus]);
  return (
    <Text ref={end} style={styles.muted}>
      {text}
    </Text>
  );
}

/** What stands below the entries: a failure, the way to older ones, or that there are no more. */
function FeedEnd({
  feed: { addedNothing, entries, failure, hasMore, load, loading },
  endText,
  texts,
}: {
  readonly feed: ActivityFeed;
  readonly endText: string;
  readonly texts: ActivityTexts;
}): ReactElement | null {
  const { t, failure: failureText } = texts;
  const styles = usePermissionStyles();
  if (failure !== undefined) return <LoadFailure onRetry={load} text={failureText(failure)} />;
  if (loading) {
    return <Notice text={t(entries === undefined ? 'loading' : 'loadingMore')} tone="muted" />;
  }
  if (hasMore) {
    return (
      <View style={styles.actions}>
        <ActionButton label={t('more')} onPress={load} secondary />
      </View>
    );
  }
  return entries === undefined || entries.length === 0 ? null : (
    <ListEnd takesFocus={addedNothing} text={endText} />
  );
}

export function NoMatch({
  texts: { t },
  onReset,
}: {
  readonly texts: ActivityTexts;
  readonly onReset: () => void;
}): ReactElement {
  const styles = usePermissionStyles();
  return (
    <View style={styles.field}>
      <Notice text={t('noMatch')} tone="muted" />
      <View style={styles.actions}>
        <ActionButton label={t('filters.reset')} onPress={onReset} secondary />
      </View>
    </View>
  );
}

/** The entries that arrived, by day, and what stands below them. */
export function EntryList({
  feed,
  empty,
  endText,
  texts,
  timeZone,
}: {
  readonly feed: ActivityFeed;
  /** Instead of a list without entries. */
  readonly empty: ReactNode;
  readonly endText: string;
  readonly texts: ActivityTexts;
  readonly timeZone: string;
}): ReactNode {
  const { added, entries } = feed;
  if (entries?.length === 0) return empty;
  return (
    <>
      {entries === undefined ? null : (
        <Days added={added} entries={entries} texts={texts} timeZone={timeZone} />
      )}
      <FeedEnd endText={endText} feed={feed} texts={texts} />
    </>
  );
}

/** The entries of one search. Render another search with another `key`. */
export function Feed({
  search,
  isFiltered,
  onReset,
  texts,
  timeZone,
}: {
  readonly search: ActivitySearch;
  readonly isFiltered: boolean;
  readonly onReset: () => void;
  readonly texts: ActivityTexts;
  readonly timeZone: string;
}): ReactElement {
  const { t } = texts;
  const empty = isFiltered ? (
    <NoMatch onReset={onReset} texts={texts} />
  ) : (
    <Notice text={t('empty')} tone="muted" />
  );
  return (
    <EntryList
      empty={empty}
      endText={t(ACTIVITY_PAGE.archive ? 'archive.end' : 'end')}
      feed={useFeed(search, timeZone)}
      texts={texts}
      timeZone={timeZone}
    />
  );
}
