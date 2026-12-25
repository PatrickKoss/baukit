import type { ReactElement } from 'react';
import type { ConsentNotice } from '@baukit/api-runtime/consent';

import { LoadFailure } from './app-panels';
import { useLanguage } from './localization/language';
import { settingsCopy } from './settings/copy';

/** Only a choice the server has not confirmed gets a retry. The other notices ask for a new choice. */
export function ConsentNoticeText({
  notice,
  onRetry,
}: {
  readonly notice: ConsentNotice | undefined;
  readonly onRetry: (() => void) | undefined;
}): ReactElement | null {
  const copy = settingsCopy[useLanguage()].analytics;
  if (notice === undefined) return null;
  const text = copy.notice[notice];
  return notice === 'not_saved' && onRetry !== undefined ? (
    <LoadFailure onRetry={onRetry} retryLabel={copy.checkAgain}>
      {text}
    </LoadFailure>
  ) : (
    <p role="status">{text}</p>
  );
}
