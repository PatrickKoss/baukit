import {
  useEffect,
  useId,
  useMemo,
  useRef,
  type ReactElement,
  type ReactNode,
  type RefObject,
} from 'react';
import {
  groupActivityByDay,
  type ActivityEntry,
  type ActivitySearch,
} from '@baukit/api-runtime/activity';

import { LoadFailure } from '../app-panels';
import { statusCopy } from '../api-status';
import { ACTIVITY_PAGE } from './options';
import { dayText, entryText, type ActivityTexts } from './texts';
import { useFeed, type ActivityFeed } from './use-feed';

function EntryRow({
  entry,
  texts,
  row,
}: {
  readonly entry: ActivityEntry;
  readonly texts: ActivityTexts;
  readonly row: RefObject<HTMLLIElement | null> | undefined;
}): ReactElement {
  const { what, when } = entryText(texts, entry);
  return (
    <li ref={row} tabIndex={-1}>
      <p>
        <strong>{what}</strong> <span className="muted">{when}</span>
      </p>
    </li>
  );
}

function Days({
  entries,
  focused,
  row,
  texts,
}: {
  readonly entries: readonly ActivityEntry[];
  /** The entry that gets the focus. */
  readonly focused: string | undefined;
  readonly row: RefObject<HTMLLIElement | null>;
  readonly texts: ActivityTexts;
}): ReactElement {
  const { timeZone } = texts;
  const list = useId();
  const days = useMemo(() => groupActivityByDay(entries, timeZone), [entries, timeZone]);
  return (
    <>
      {days.map(({ date, entries: ofDay }) => (
        <section aria-labelledby={`${list}-${date}`} className="activity-day" key={date}>
          <h3 id={`${list}-${date}`}>{dayText(texts, date)}</h3>
          <ul className="activity-entries">
            {ofDay.map((entry) => (
              <EntryRow
                entry={entry}
                key={entry.id}
                row={entry.id === focused ? row : undefined}
                texts={texts}
              />
            ))}
          </ul>
        </section>
      ))}
    </>
  );
}

export function NoMatch({
  copy,
  onReset,
}: {
  readonly copy: ActivityTexts['copy'];
  readonly onReset: () => void;
}): ReactElement {
  return (
    <>
      <p role="status">{copy.noMatch}</p>
      <button className="action secondary" onClick={onReset} type="button">
        {copy.filters.reset}
      </button>
    </>
  );
}

/** Below the entries. The button stays through loading and a failure, so that it keeps the focus. */
function FeedEnd({
  feed: { failure, hasMore, load, loading },
  end,
  endText,
  copy,
}: {
  readonly feed: ActivityFeed;
  readonly end: RefObject<HTMLParagraphElement | null>;
  readonly endText: string;
  readonly copy: ActivityTexts['copy'];
}): ReactElement {
  if (!hasMore) {
    return (
      <p className="muted" ref={end} tabIndex={-1}>
        {endText}
      </p>
    );
  }
  return (
    <>
      <p className="muted" role="status">
        {loading ? copy.loadingMore : ''}
      </p>
      {failure === undefined ? null : (
        <p className="error" role="alert">
          {copy.failure[failure.code]}
        </p>
      )}
      <button className="action secondary" onClick={load} type="button">
        {failure === undefined ? copy.more : statusCopy().retry}
      </button>
    </>
  );
}

/** The entries that arrived, by day, and what stands below them. */
export function EntryList({
  feed,
  empty,
  endText,
  texts,
}: {
  readonly feed: ActivityFeed;
  /** Instead of a list without entries. */
  readonly empty: ReactNode;
  readonly endText: string;
  readonly texts: ActivityTexts;
}): ReactNode {
  const { copy } = texts;
  const { entries, failure, load, shownBefore } = feed;
  const row = useRef<HTMLLIElement>(null);
  const end = useRef<HTMLParagraphElement>(null);
  useEffect(() => {
    if (shownBefore !== undefined) (row.current ?? end.current)?.focus();
  }, [shownBefore]);

  if (entries === undefined) {
    return failure === undefined ? (
      <p className="muted" role="status">
        {copy.loading}
      </p>
    ) : (
      <LoadFailure onRetry={load}>{copy.failure[failure.code]}</LoadFailure>
    );
  }
  if (entries.length === 0) return empty;
  const added = shownBefore === undefined ? undefined : entries[shownBefore]?.id;
  return (
    <>
      <Days entries={entries} focused={added} row={row} texts={texts} />
      <FeedEnd copy={copy} end={end} endText={endText} feed={feed} />
    </>
  );
}

/** The entries of one search. Render another search with another `key`. */
export function Feed({
  search,
  isFiltered,
  onReset,
  texts,
}: {
  readonly search: ActivitySearch;
  readonly isFiltered: boolean;
  readonly onReset: () => void;
  readonly texts: ActivityTexts;
}): ReactElement {
  const { copy, timeZone } = texts;
  const empty = isFiltered ? (
    <NoMatch copy={copy} onReset={onReset} />
  ) : (
    <p className="muted" role="status">
      {copy.empty}
    </p>
  );
  return (
    <EntryList
      empty={empty}
      endText={ACTIVITY_PAGE.archive ? copy.archive.end : copy.end}
      feed={useFeed(search, timeZone)}
      texts={texts}
    />
  );
}
