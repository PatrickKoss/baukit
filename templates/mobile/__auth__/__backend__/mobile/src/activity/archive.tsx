import { useCallback, useEffect, useRef, useState, type ReactElement, type ReactNode } from 'react';
import { Text, View } from 'react-native';
import { announce, focusAccessibilityElement } from '@baukit/a11y-core';
import {
  activityFailure,
  archiveRequestState,
  isArchiveResultGone,
  type ArchiveRequest,
} from '@baukit/api-runtime/activity';

import { ActionButton } from '../action-button';
import { LoadFailure } from '../permissions/credential-list';
import { Notice } from '../permissions/notice';
import { usePermissionStyles } from '../permissions/styles';
import { ArchiveForm } from './archive-form';
import { EntryList } from './feed';
import type { ActivityTexts } from './texts';
import { useArchiveRequests, type ArchiveRequests } from './use-archive';
import { useArchiveResult } from './use-feed';

interface ListTexts {
  readonly texts: ActivityTexts;
  readonly timeZone: string;
}

function ArchiveResult({
  id,
  onGone,
  texts,
  timeZone,
}: ListTexts & {
  readonly id: string;
  /** Must not change between renders. */
  readonly onGone: () => void;
}): ReactElement {
  const { t } = texts;
  const feed = useArchiveResult(id);
  const isGone = isArchiveResultGone(feed.error);
  useEffect(() => {
    if (isGone) onGone();
  }, [isGone, onGone]);
  if (isGone) return <Notice text={t('archive.gone')} tone="error" />;
  return (
    <EntryList
      empty={<Notice text={t('archive.empty')} tone="muted" />}
      endText={t('archive.resultEnd')}
      feed={feed}
      texts={texts}
      timeZone={timeZone}
    />
  );
}

/** The state of a request. A screen reader says it when it changes, but not when the list opens. */
function RequestState({ text }: { readonly text: string }): ReactElement {
  const styles = usePermissionStyles();
  const said = useRef(text);
  useEffect(() => {
    if (said.current !== text) announce(text);
    said.current = text;
  }, [text]);
  return <Text style={styles.muted}>{text}</Text>;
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
  const { archivePeriod, archiveState, t } = texts;
  const styles = usePermissionStyles();
  const period = archivePeriod(request);
  const action = t(isOpen ? 'archive.hide' : 'archive.show');
  const spoken = {
    label: t('archive.named', { action, period }),
    hint: t('archive.showHint'),
  };
  return (
    <>
      <View style={styles.card} testID={`archive-${request.id}`}>
        <Text style={styles.name}>{period}</Text>
        <RequestState text={archiveState(request)} />
        {archiveRequestState(request) === 'ready' ? (
          <View style={styles.actions}>
            <ActionButton label={action} onPress={onToggle} secondary spoken={spoken} />
          </View>
        ) : null}
      </View>
      {children}
    </>
  );
}

function RequestList({
  requests: { latest, reload, retry, state },
  opened,
  onOpen,
  texts,
  timeZone,
}: ListTexts & {
  readonly requests: ArchiveRequests['requests'];
  readonly opened: string | undefined;
  readonly onOpen: (id: string | undefined) => void;
}): ReactElement | null {
  const { failure, t } = texts;
  const styles = usePermissionStyles();
  if (latest === undefined) {
    return state.status === 'failed' ? (
      <LoadFailure onRetry={retry} text={failure(activityFailure(state.error))} />
    ) : (
      <Text style={styles.muted}>{t('archive.loading')}</Text>
    );
  }
  if (latest.length === 0) return null;
  return (
    <>
      <Text accessibilityRole="header" aria-level={3} style={styles.label}>
        {t('archive.requests')}
      </Text>
      {latest.map((request) => {
        const isOpen = request.id === opened && archiveRequestState(request) === 'ready';
        return (
          <RequestRow
            isOpen={isOpen}
            key={request.id}
            onToggle={() => {
              onOpen(isOpen ? undefined : request.id);
            }}
            request={request}
            texts={texts}
          >
            {isOpen ? (
              <ArchiveResult id={request.id} onGone={reload} texts={texts} timeZone={timeZone} />
            ) : null}
          </RequestRow>
        );
      })}
    </>
  );
}

/** The way to entries that are no longer in the feed. */
export function Archive({ texts, timeZone }: ListTexts): ReactElement {
  const { t } = texts;
  const styles = usePermissionStyles();
  const archive = useArchiveRequests();
  const { latest } = archive.requests;
  const [opened, setOpened] = useState<string>();
  const heading = useRef<Text>(null);
  const focusHeading = useCallback(() => {
    focusAccessibilityElement(heading);
  }, []);
  const isClosed =
    opened !== undefined &&
    latest?.some((one) => one.id === opened && archiveRequestState(one) === 'ready') === false;
  useEffect(() => {
    if (isClosed) focusHeading();
  }, [focusHeading, isClosed]);

  return (
    <View style={styles.section}>
      <Text accessibilityRole="header" aria-level={2} ref={heading} style={styles.sectionTitle}>
        {t('archive.title')}
      </Text>
      <Text style={styles.text}>{t('archive.intro')}</Text>
      <ArchiveForm archive={archive} onReturn={focusHeading} texts={texts} timeZone={timeZone} />
      <RequestList
        onOpen={setOpened}
        opened={opened}
        requests={archive.requests}
        texts={texts}
        timeZone={timeZone}
      />
    </View>
  );
}
