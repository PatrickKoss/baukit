import { useEffect, useRef, type ReactElement } from 'react';
import type { CreatedApiToken } from '@baukit/api-runtime/permissions';
import { useAsyncAction } from '@baukit/async/react';

import { fillText } from '../fill-text';
import { useTexts } from './texts';

const copyToClipboard = (text: string): Promise<void> => navigator.clipboard.writeText(text);

/** The only place that shows the secret of a new token. It goes with this component. */
export function CreatedToken({
  created,
  onDone,
}: {
  readonly created: CreatedApiToken;
  readonly onDone: () => void;
}): ReactElement {
  const { secret } = useTexts().copy;
  const heading = useRef<HTMLHeadingElement>(null);
  const copying = useAsyncAction(copyToClipboard);
  useEffect(() => {
    heading.current?.focus();
  }, [created]);
  return (
    <div className="created-token">
      <h3 ref={heading} tabIndex={-1}>
        {fillText(secret.title, { name: created.name })}
      </h3>
      <p>{secret.text}</p>
      <code>{created.token}</code>
      <div className="actions">
        <button
          className="action"
          onClick={() => {
            copying.run(created.token);
          }}
          type="button"
        >
          {secret.copy}
        </button>
        <button className="action secondary" onClick={onDone} type="button">
          {secret.done}
        </button>
      </div>
      <p className="success" role="status">
        {copying.state.status === 'done' ? secret.copied : ''}
      </p>
      {copying.state.status === 'failed' ? (
        <p className="error" role="alert">
          {secret.copyFailed}
        </p>
      ) : null}
    </div>
  );
}
