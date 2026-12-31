import type { ReactElement, ReactNode, RefObject } from 'react';
import type { AgentGrant, ApiToken, Permission } from '@baukit/api-runtime/permissions';

import { LoadFailure } from '../app-panels';
import { fillText } from '../fill-text';
import { FailureText } from './dialog-parts';
import { chosenLines } from './object-texts';
import { permissionLabel } from './permission-labels';
import { askFirstLines, formatDay, limitLines, stateText, useTexts } from './texts';
import type { AccountLoad } from './use-account-load';
import type { Section } from './use-section';

export function RowButton({
  text,
  name,
  onClick,
}: {
  readonly text: string;
  readonly name: string;
  readonly onClick: () => void;
}): ReactElement {
  return (
    <button
      aria-label={`${text}: ${name}`}
      className="action secondary"
      onClick={onClick}
      type="button"
    >
      {text}
    </button>
  );
}

/** One token or agent: what it is, what it may do, how long, and its buttons. */
export function CredentialRow({
  name,
  detail,
  credential,
  known,
  noPermissions,
  children,
}: {
  readonly name: string;
  readonly detail: string;
  readonly credential: ApiToken | AgentGrant;
  readonly known: readonly Permission[] | undefined;
  readonly noPermissions?: string;
  readonly children: ReactNode;
}): ReactElement {
  const texts = useTexts();
  const { copy, language } = texts;
  const { createdAt, lastUsedAt, permissions } = credential;
  return (
    <li className="credential">
      <h3>{name}</h3>
      <p className="muted credential-detail">{detail}</p>
      <p>{stateText(texts, credential)}</p>
      {permissions.length === 0 ? (
        <p className="muted">{noPermissions}</p>
      ) : (
        <ul>
          {permissions.map((scope) => (
            <li key={scope}>{permissionLabel(language, scope)}</li>
          ))}
        </ul>
      )}
      {[
        ...chosenLines(language, credential),
        ...askFirstLines(texts, credential),
        ...limitLines(texts, known, credential),
      ].map((line) => (
        <p key={line}>{line}</p>
      ))}
      <p className="muted">
        {fillText(copy.created, { date: formatDay(createdAt) })}
        {'. '}
        {lastUsedAt === undefined
          ? copy.neverUsed
          : fillText(copy.lastUsed, { date: formatDay(lastUsedAt) })}
        .
      </p>
      <div className="actions">{children}</div>
    </li>
  );
}

function Rows<T extends { readonly id: string }>({
  load,
  failed,
  loading,
  empty,
  row,
}: {
  readonly load: AccountLoad<readonly T[]>;
  readonly failed: string;
  readonly loading: string;
  readonly empty: string;
  readonly row: (credential: T) => ReactNode;
}): ReactElement {
  const { latest, retry, state } = load;
  return (
    <>
      {state.status === 'failed' ? <LoadFailure onRetry={retry}>{failed}</LoadFailure> : null}
      {state.status === 'running' && latest === undefined ? (
        <p className="muted" role="status">
          {loading}
        </p>
      ) : null}
      {latest?.length === 0 ? <p className="muted">{empty}</p> : null}
      {latest === undefined || latest.length === 0 ? null : (
        <ul className="credentials">{latest.map(row)}</ul>
      )}
    </>
  );
}

/** A panel with its heading, its explanation, the outcome of the last change and the list. */
export function CredentialSection<T extends { readonly id: string }, Dialog>({
  id,
  title,
  text,
  heading,
  section,
  children,
  ...rows
}: Parameters<typeof Rows<T>>[0] & {
  readonly id: string;
  readonly title: string;
  readonly text: string;
  readonly heading: RefObject<HTMLHeadingElement | null>;
  readonly section: Section<Dialog>;
  readonly children?: ReactNode;
}): ReactElement {
  return (
    <section aria-labelledby={id} className="panel">
      <h2 id={id} ref={heading} tabIndex={-1}>
        {title}
      </h2>
      <p className="muted">{text}</p>
      <p className="success" role="status">
        {section.message}
      </p>
      {section.dialog === undefined ? <FailureText failure={section.failure} /> : null}
      {children}
      <Rows {...rows} />
    </section>
  );
}
