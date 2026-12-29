import type { ReactElement } from 'react';
import { useAsyncAction } from '@baukit/async/react';

import type { AuthSession } from './auth-session';
import { deleteProfileCopy } from './delete-profile-copy';
import { useLanguage } from './localization/language';

/** For a signed-out person: data of an account whose deletion got no answer is still on this device. */
export function UnansweredErasure({
  session: { authenticated, finishingSignIn, localData },
}: {
  readonly session: Pick<AuthSession, 'authenticated' | 'finishingSignIn' | 'localData'>;
}): ReactElement | null {
  const copy = deleteProfileCopy(useLanguage());
  const { state, run } = useAsyncAction(localData.deleteUnansweredErasures);
  if (authenticated || finishingSignIn || !localData.hasUnansweredErasure) return null;
  return (
    <>
      <p className="muted">{copy.unanswered}</p>
      {state.status === 'failed' ? (
        <p className="error" role="alert">
          {copy.deleteFromDeviceFailed}
        </p>
      ) : null}
      <button
        className="action secondary"
        type="button"
        disabled={state.status === 'running'}
        onClick={() => {
          run();
        }}
      >
        {copy.deleteFromDevice}
      </button>
    </>
  );
}
