import { useCallback, useEffect, useRef, useState, type ReactElement, type ReactNode } from 'react';
import {
  activityFailure,
  archiveRequestState,
  isArchiveResultGone,
  type ArchiveRequest,
} from '@baukit/api-runtime/activity';

import { LoadFailure } from '../app-panels';
import type { AuthSession } from '../auth-session';
import { fillText } from '../fill-text';
import { ArchiveForm } from './archive-form';
import { EntryList } from './feed';
import { archivePeriodText, archiveStateText, type ActivityTexts } from './texts';
import { useArchiveRequests } from './use-archive';
import { useArchiveResult } from './use-feed';

function ArchiveResult({
  id,
  onGone,
  texts,
}: {
  readonly id: string;
  /** Must not change between renders. */
  readonly onGone: () => void;
  readonly texts: ActivityTexts;
}): ReactElement {
  const copy = texts.copy.archive;
  const feed = useArchiveResult(id);
  const isGone = isArchiveResultGone(feed.error);
  useEffect(() => {
    if (isGone) onGone();
  }, [isGone, onGone]);
  if (isGone) {
    return (
      <p className="error" role="alert">
        {copy.gone}
      </p>
    );
  }
  const empty = (
    <p className="muted" role="status">
      {copy.empty}
    </p>
  );
  return <EntryList empty={empty} endText={copy.resultEnd} feed={feed} texts={texts} />;
}

function RequestRow({
  request,
  isOpen,
  onToggle,
  texts,
  children,
}: {
  readonly request: ArchiveRequest;
  readonly isOpen: boolean;
  readonly onToggle: () => void;
  readonly texts: ActivityTexts;
  readonly children: ReactNode;
}): ReactElement {
  const copy = texts.copy.archive;
  const period = archivePeriodText(texts, request);
  const action = isOpen ? copy.hide : copy.show;
  return (
    <li>
      <p>
        <strong>{period}</strong>
      </p>
      <p className="muted" role="status">
        {archiveStateText(texts, request)}
      </p>
      {archiveRequestState(request) === 'ready' ? (
        <button
          aria-expanded={isOpen}
          aria-label={fillText(copy.named, { action, period })}
          className="action secondary"
          onClick={onToggle}
          type="button"
        >
          {action}
        </button>
      ) : null}
      {children}
    </li>
  );
}

/** The way to entries that are no longer in the feed. */
export function Archive({
  signIn,
  texts,
}: {
  readonly signIn: AuthSession['signIn'];
  readonly texts: ActivityTexts;
}): ReactElement {
  const copy = texts.copy.archive;
  const archive = useArchiveRequests();
  const { latest, reload, retry, state } = archive.requests;
  const [opened, setOpened] = useState<string>();
  const heading = useRef<HTMLHeadingElement>(null);
  const focusHeading = useCallback(() => {
    heading.current?.focus();
  }, []);
  const isClosed =
    opened !== undefined &&
    latest?.some((one) => one.id === opened && archiveRequestState(one) === 'ready') === false;
  useEffect(() => {
    const hasLostFocus = document.activeElement === document.body;
    if (isClosed && hasLostFocus) heading.current?.focus({ preventScroll: true });
  }, [isClosed]);

  return (
    <section aria-labelledby="activity-archive" className="panel">
      <h2 id="activity-archive" ref={heading} tabIndex={-1}>
        {copy.title}
      </h2>
      <p>{copy.intro}</p>
      <ArchiveForm archive={archive} onReturn={focusHeading} signIn={signIn} texts={texts} />
      {latest === undefined && state.status === 'running' ? (
        <p className="muted" role="status">
          {copy.loading}
        </p>
      ) : null}
      {latest === undefined && state.status === 'failed' ? (
        <LoadFailure onRetry={retry}>
          {texts.copy.failure[activityFailure(state.error).code]}
        </LoadFailure>
      ) : null}
      {latest === undefined || latest.length === 0 ? null : (
        <>
          <h3>{copy.requests}</h3>
          <ul className="activity-entries">
            {latest.map((request) => {
              const isOpen = request.id === opened && archiveRequestState(request) === 'ready';
              return (
                <RequestRow
                  isOpen={isOpen}
                  key={request.id}
                  onToggle={() => {
                    setOpened(isOpen ? undefined : request.id);
                  }}
                  request={request}
                  texts={texts}
                >
                  {isOpen ? <ArchiveResult id={request.id} onGone={reload} texts={texts} /> : null}
                </RequestRow>
              );
            })}
          </ul>
        </>
      )}
    </section>
  );
}
