import type { ReactElement } from 'react';
import type { ConsentNotice } from '@baukit/api-runtime/consent';

import { LoadFailure } from './app-panels';
import { consentNoticeText } from './consent';

/** Only a choice the server has not confirmed gets a retry. The other notices ask for a new choice. */
export function ConsentNoticeText({
  notice,
  onRetry,
}: {
  readonly notice: ConsentNotice | undefined;
  readonly onRetry: (() => void) | undefined;
}): ReactElement | null {
  if (notice === undefined) return null;
  const text = consentNoticeText[notice];
  return notice === 'not_saved' && onRetry !== undefined ? (
    <LoadFailure onRetry={onRetry} retryLabel="Check again">
      {text}
    </LoadFailure>
  ) : (
    <p role="status">{text}</p>
  );
}
