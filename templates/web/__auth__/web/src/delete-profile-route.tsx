import { useCallback, useRef, type ReactElement } from 'react';
import type {
  ProfileErasureClient,
  ProfileErasurePollingOptions,
} from '@baukit/api-runtime/erasure';

import { createDeleteProfileClient, deleteProfile } from './delete-profile';
import { DeleteProfileScreen } from './delete-profile-screen';

export function DeleteProfileRoute({
  subject,
  profileId,
  eraseLocalPartition,
  onSignedOut,
  ready,
  signedIn,
  onSignIn,
}: {
  readonly subject: string | undefined;
  readonly profileId: string | undefined;
  readonly eraseLocalPartition: () => Promise<void>;
  readonly onSignedOut: () => void;
  readonly ready: boolean;
  readonly signedIn: boolean;
  readonly onSignIn: () => void;
}): ReactElement {
  const client = useRef<ProfileErasureClient | null>(null);
  const poll = useCallback((operationId: string, options: ProfileErasurePollingOptions) => {
    if (client.current === null) return Promise.reject(new Error('No deletion request to check.'));
    return client.current.poll(operationId, options);
  }, []);
  return (
    <DeleteProfileScreen
      available={subject !== undefined && ready}
      {...(signedIn ? {} : { onSignIn })}
      erase={async () => {
        if (subject === undefined || profileId === undefined) {
          throw new Error('No confirmed profile.');
        }
        client.current = await createDeleteProfileClient(profileId);
        return deleteProfile({
          profileId,
          client: client.current,
          eraseLocalPartition,
          onSignedOut,
        });
      }}
      poll={poll}
    />
  );
}
